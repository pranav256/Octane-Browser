//! Fixed worker fixture services. Every token remains owned by Servo's file manager.
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fonts_traits::{FontIdentifier, FontTemplate, SystemFontServiceMessage};
use net_traits::blob_url_store::BlobURLStoreError;
use net_traits::filemanager_thread::{FileManagerThreadMsg, GetTokenForFileReply};
use net_traits::{BlobTokenRefreshRequest, BlobTokenRevocationRequest, CoreResourceMsg};
use servo::accesskit::Uuid;
use servo::profile_traits::mem::{
    MemoryReportResult, ProcessReports, ProfilerChan, ProfilerMsg, Reporter, ReporterRequest,
};
use servo_base::generic_channel::{
    self, GenericCallback, GenericSender, ReceiveError, TryReceiveError,
};
use servo_base::id::{PainterId, PipelineNamespaceId, PipelineNamespaceRequest};
use servo_url::ImmutableOrigin;

use super::windows_frame::{FRAME, MAX, OK, frame};
use super::windows_namespace_pipe::{
    ALLOCATE, DEADLINE, RECEIVE, REPLY_PORT, REQUEST_PORT, wait_for_frame,
};

const REFRESH: u8 = 3;
const REVOKE: u8 = 4;
const RELEASE: u8 = 5;
const FONT_TEMPLATES: u8 = 6;
const FONT_CHUNK: u8 = 7;
const FONT_INSTANCE: u8 = 8;
const FONT_REPLY_LIMIT: usize = 16 * MAX;
const MEMORY_READY: u8 = 9;
const MEMORY_POLL: u8 = 10;
const MEMORY_BEGIN: u8 = 11;
const MEMORY_CHUNK: u8 = 12;
const MEMORY_REPLY_LIMIT: usize = 512 * MAX;
const MAX_REPORTS: usize = 2048;
pub type Services = Arc<Mutex<Option<BlobService>>>;

pub struct MemoryService {
    sender: ProfilerChan,
    name: String,
    pending: Arc<Mutex<Option<ReporterRequest>>>,
    registered: bool,
}

impl MemoryService {
    pub fn new(sender: ProfilerChan) -> Self {
        check_process_report_refusals();
        Self {
            sender,
            name: format!("system-content-proxy-{}", std::process::id()),
            pending: Arc::new(Mutex::new(None)),
            registered: false,
        }
    }

    fn register(&mut self) {
        assert!(!self.registered);
        let slot = self.pending.clone();
        let seen = Arc::new(AtomicBool::new(false));
        let callback = GenericCallback::new(move |message| {
            let request: ReporterRequest = message.expect("memory reporter request");
            assert!(
                !seen.swap(true, Ordering::AcqRel),
                "Duplicate memory request"
            );
            *slot.lock().unwrap() = Some(request);
        })
        .unwrap();
        self.sender.send(ProfilerMsg::RegisterReporter(
            self.name.clone(),
            Reporter(callback),
        ));
        self.registered = true;
    }
}

impl Drop for MemoryService {
    fn drop(&mut self) {
        if self.registered {
            self.sender
                .send(ProfilerMsg::UnregisterReporter(self.name.clone()));
            self.registered = false;
        }
    }
}

fn valid_process_reports(bytes: &[u8], expected_pid: u32) -> Option<ProcessReports> {
    if bytes.is_empty() || bytes.len() > MEMORY_REPLY_LIMIT {
        return None;
    }
    let reports: ProcessReports = serde_json::from_slice(bytes).ok()?;
    if serde_json::to_vec(&reports).ok()?.as_slice() != bytes
        || reports.pid != expected_pid
        || reports.reports.is_empty()
        || reports.reports.len() > MAX_REPORTS
        || reports.reports.iter().any(|report| {
            report.path.is_empty()
                || report.path.len() > 16
                || report.path.iter().any(|segment| segment.len() > 1024)
        })
    {
        return None;
    }
    Some(reports)
}

fn check_process_report_refusals() {
    use serde_json::{Value, json};
    let sample = json!({
        "pid": 1,
        "reports": [{"path": ["test"], "kind": "NonExplicitSize", "size": 1}]
    });
    let encode = |value: Value| {
        serde_json::to_vec(&serde_json::from_value::<ProcessReports>(value).unwrap()).unwrap()
    };
    let valid = encode(sample.clone());
    assert!(valid_process_reports(&valid, 1).is_some());
    let mut trailing = valid.clone();
    trailing.push(b' ');
    let mut unknown = valid[..valid.len() - 1].to_vec();
    unknown.extend_from_slice(b",\"unknown\":0}");
    for invalid in [
        Vec::new(),
        b"{".to_vec(),
        vec![0; MEMORY_REPLY_LIMIT + 1],
        trailing,
        unknown,
    ] {
        assert!(valid_process_reports(&invalid, 1).is_none());
    }
    for (path, value) in [
        ("/pid", json!(2)),
        ("/reports", json!([])),
        (
            "/reports",
            json!(vec![sample["reports"][0].clone(); MAX_REPORTS + 1]),
        ),
        ("/reports/0/path", json!([])),
        ("/reports/0/path", json!(vec!["x"; 17])),
        ("/reports/0/path", json!(["x".repeat(1025)])),
    ] {
        let mut invalid = sample.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(valid_process_reports(&encode(invalid), 1).is_none());
    }
    eprintln!("startup_graph_memory_refusals=11 verified=true");
}

pub struct FontService {
    pub sender: GenericSender<SystemFontServiceMessage>,
    pub painter: Mutex<Option<PainterId>>,
}

fn valid_font_instance(
    message: &SystemFontServiceMessage,
    painter: Option<PainterId>,
    issued: &[FontIdentifier],
) -> bool {
    matches!(message,
        SystemFontServiceMessage::GetFontInstance(id, font, size, _, _, variations, _)
        if Some(*id) == painter && issued.contains(font)
            && (1..=12000).contains(&size.0) && variations.is_empty())
}

fn font_query(
    payload: &[u8],
    reply: GenericSender<Vec<FontTemplate>>,
) -> Option<SystemFontServiceMessage> {
    if payload.len() > MAX {
        return None;
    }
    let (descriptor, family) = serde_json::from_slice(payload).ok()?;
    if serde_json::to_vec(&(&descriptor, &family)).ok()?.as_slice() != payload {
        return None;
    }
    let message = SystemFontServiceMessage::GetFontTemplates(descriptor, family, reply);
    if let SystemFontServiceMessage::GetFontTemplates(Some(descriptor), _, _) = &message
        && (!(1..=12000).contains(&descriptor.pt_size.0)
            || !descriptor.variation_settings.is_empty())
    {
        return None;
    }
    Some(message)
}

fn check_font_query_refusals() {
    let (reply, _) = generic_channel::ipc_channel().unwrap();
    for payload in [
        b"null".as_slice(),
        b"{}",
        b"[]",
        b"[null,null]",
        b"[null,1]",
        b"[null,{}]",
        &[b' '; MAX + 1],
    ] {
        assert!(font_query(payload, reply.clone()).is_none());
    }
    eprintln!("startup_graph_font_request_refusals=7 verified=true");
}

pub struct BlobService {
    pub id: Uuid,
    pub origin: ImmutableOrigin,
    service: Option<GetTokenForFileReply>,
    tokens: HashSet<Uuid>,
}

impl BlobService {
    pub fn new(id: Uuid, origin: ImmutableOrigin) -> Self {
        Self {
            id,
            origin,
            service: None,
            tokens: HashSet::new(),
        }
    }

    pub fn claimed(&mut self, reply: &GetTokenForFileReply) {
        assert!(
            self.tokens
                .insert(reply.token.expect("Worker Blob has no claim"))
        );
        self.service = Some(GetTokenForFileReply {
            token: None,
            revoke_sender: reply.revoke_sender.clone(),
            refresh_sender: reply.refresh_sender.clone(),
        });
    }

    pub fn owns(&self, token: &net_traits::blob_url_store::BlobToken) -> bool {
        token.file_id == self.id
            && token.origin == self.origin
            && !token.disowned
            && self.tokens.contains(&token.token)
    }

    pub fn valid_fetch(
        &self,
        request: &net_traits::request::RequestBuilder,
        document: &net_traits::request::RequestBuilder,
    ) -> bool {
        use net_traits::blob_url_store::UrlWithBlobClaim;
        use net_traits::request::{
            CredentialsMode, Destination, Origin, ParserMetadata, Referrer, RequestBuilder,
            RequestMode,
        };
        if request.body.is_some()
            || !request.url_list.is_empty()
            || request
                .client
                .as_ref()
                .is_none_or(|client| !client.preloaded_resources.is_empty())
            || request.url.token().is_none_or(|token| !self.owns(token))
            || request.url.as_str() != format!("blob:null/{}", self.id)
        {
            return false;
        }
        let mut client = document.client.clone().unwrap();
        client.origin = Origin::Origin(self.origin.clone());
        // The loaded fixture document uses its response referrer policy.
        Arc::make_mut(&mut client.policy_container).referrer_policy =
            net_traits::ReferrerPolicy::EmptyString;
        let url = UrlWithBlobClaim::new(request.url.url(), None);
        let mut expected = RequestBuilder::new(
            document.target_webview_id,
            url.clone(),
            Referrer::NoReferrer,
        )
        .client(client)
        .pipeline_id(document.pipeline_id)
        .destination(Destination::Worker)
        .mode(RequestMode::SameOrigin)
        .credentials_mode(CredentialsMode::CredentialsSameOrigin)
        .parser_metadata(ParserMetadata::NotParserInserted)
        .use_url_credentials(true);
        expected.id = request.id;
        let mut received = request.clone();
        received.url = url;
        serde_json::to_value(received).unwrap() == serde_json::to_value(expected).unwrap()
    }

    pub fn check_fetch(
        &self,
        request: &net_traits::request::RequestBuilder,
        document: &net_traits::request::RequestBuilder,
    ) {
        use net_traits::request::{Destination, Referrer, RequestMode};
        assert!(
            self.valid_fetch(request, document),
            "Altered worker Fetch: {request:?}"
        );
        let mut altered = request.clone();
        altered.destination = Destination::Document;
        assert!(!self.valid_fetch(&altered, document));
        altered = request.clone();
        altered.mode = RequestMode::Navigate;
        assert!(!self.valid_fetch(&altered, document));
        altered = request.clone();
        altered.url = net_traits::blob_url_store::UrlWithBlobClaim::new(request.url.url(), None);
        assert!(!self.valid_fetch(&altered, document));
        altered = request.clone();
        altered.pipeline_id = None;
        assert!(!self.valid_fetch(&altered, document));
        altered = request.clone();
        altered
            .headers
            .insert("x-altered-worker", "true".parse().unwrap());
        assert!(!self.valid_fetch(&altered, document));
        altered = request.clone();
        altered.referrer = Referrer::ReferrerUrl(document.url.url());
        assert!(!self.valid_fetch(&altered, document));
        altered = request.clone();
        Arc::make_mut(&mut altered.client.as_mut().unwrap().policy_container).referrer_policy =
            net_traits::ReferrerPolicy::StrictOriginWhenCrossOrigin;
        assert!(!self.valid_fetch(&altered, document));
        eprintln!("startup_graph_worker_request_refusals=7 verified=true");
    }
}

pub struct Connection(Mutex<Option<(File, File)>>);

impl Connection {
    pub fn new(output: File, input: File) -> Self {
        Self(Mutex::new(Some((output, input))))
    }

    fn request(&self, op: u8, payload: &[u8]) -> io::Result<Vec<u8>> {
        let mut connection = self.0.lock().unwrap();
        let (mut output, mut input) = connection.take().ok_or(io::ErrorKind::NotConnected)?;
        let deadline = Instant::now()
            + if op == MEMORY_BEGIN {
                Duration::from_secs(2)
            } else {
                DEADLINE
            };
        let mut exchange = |op, port, bytes: &[u8], size: Option<usize>| -> io::Result<Vec<u8>> {
            output.write_all(&frame(op, port, bytes))?;
            wait_for_frame(&input, deadline.min(Instant::now() + DEADLINE))?;
            let mut reply = [0; FRAME];
            input.read_exact(&mut reply)?;
            let size = size
                .unwrap_or_else(|| u32::from_le_bytes(reply[5..9].try_into().unwrap()) as usize);
            if size > MAX {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let bytes = &reply[9..9 + size];
            if reply != frame(OK, port, bytes) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(bytes.to_vec())
        };
        let reply = if op == FONT_TEMPLATES {
            let size = exchange(op, REQUEST_PORT, payload, Some(4))?;
            let size = u32::from_le_bytes(size.try_into().unwrap()) as usize;
            if size == 0 || size > FONT_REPLY_LIMIT {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut reply = Vec::with_capacity(size);
            for offset in (0..size).step_by(MAX) {
                reply.extend(exchange(
                    FONT_CHUNK,
                    REQUEST_PORT,
                    &(offset as u32).to_le_bytes(),
                    Some((size - offset).min(MAX)),
                )?);
            }
            reply
        } else if op == MEMORY_BEGIN {
            if payload.is_empty() || payload.len() > MEMORY_REPLY_LIMIT {
                return Err(io::ErrorKind::InvalidData.into());
            }
            exchange(
                op,
                REQUEST_PORT,
                &(payload.len() as u32).to_le_bytes(),
                Some(0),
            )?;
            for chunk in payload.chunks(MAX) {
                exchange(MEMORY_CHUNK, REQUEST_PORT, chunk, Some(0))?;
            }
            Vec::new()
        } else if op == ALLOCATE {
            assert!(payload.is_empty());
            exchange(ALLOCATE, REQUEST_PORT, &[], Some(0))?;
            exchange(RECEIVE, REPLY_PORT, &[], Some(4))?
        } else {
            exchange(
                op,
                REQUEST_PORT,
                payload,
                match op {
                    REFRESH => Some(16),
                    MEMORY_POLL => Some(1),
                    MEMORY_READY => Some(0),
                    RELEASE | FONT_INSTANCE => None,
                    _ => Some(0),
                },
            )?
        };
        *connection = Some((output, input));
        Ok(reply)
    }

    pub fn namespace(&self) -> io::Result<PipelineNamespaceId> {
        let reply = self.request(ALLOCATE, &[])?;
        Ok(PipelineNamespaceId(u32::from_le_bytes(
            reply.try_into().unwrap(),
        )))
    }
}

pub fn serve(
    mut input: std::io::PipeReader,
    mut output: std::io::PipeWriter,
    namespaces: GenericSender<PipelineNamespaceRequest>,
    services: Services,
    resource: GenericSender<CoreResourceMsg>,
    fonts: Option<Arc<FontService>>,
    mut memory: Option<MemoryService>,
) {
    let deadline = Instant::now()
        + Duration::from_secs(
            if std::env::var("VOLTEIA_NATIVE_HTTP").as_deref() == Ok("1") {
                15
            } else if memory.is_some() {
                10
            } else {
                6
            },
        );
    let (mut allocated, mut refreshed, mut revoked) = (0, 0, 0);
    let mut released = false;
    let mut disconnected = false;
    let mut font_requests = 0;
    let mut font_reply = None;
    let mut issued_fonts = Vec::new();
    let mut font_instances = 0;
    let (mut non_memory_ops, mut memory_polls, mut memory_chunks) = (0usize, 0usize, 0usize);
    let mut memory_pid: Option<u32> = None;
    let mut memory_request: Option<ReporterRequest> = None;
    let mut memory_reply: Option<(Vec<u8>, usize)> = None;
    let mut memory_reported = false;
    for _ in 0..2048 {
        match wait_for_frame(&input, deadline) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                disconnected = true;
                break;
            }
            Err(error) => panic!("Worker service pipe: {error:?}"),
        }
        let mut command = [0; FRAME];
        input.read_exact(&mut command).unwrap();
        assert!(font_reply.is_none() || command[0] == FONT_CHUNK);
        assert!(memory_reply.is_none() || command[0] == MEMORY_CHUNK);
        if !matches!(command[0], MEMORY_POLL | MEMORY_CHUNK) {
            non_memory_ops += 1;
            assert!(
                non_memory_ops <= 128,
                "Worker service operation limit reached"
            );
        }
        let reply = match command[0] {
            MEMORY_READY => {
                let service = memory.as_mut().expect("Unregistered memory service");
                assert!(memory_pid.is_none());
                let pid = u32::from_le_bytes(command[9..13].try_into().unwrap());
                assert_eq!(
                    command,
                    frame(MEMORY_READY, REQUEST_PORT, &pid.to_le_bytes())
                );
                assert!(pid != 0 && pid != std::process::id());
                // The runner binds this PID to the kernel-observed broker peer.
                service.register();
                memory_pid = Some(pid);
                frame(OK, REQUEST_PORT, &[])
            }
            MEMORY_POLL => {
                let service = memory.as_ref().expect("Unregistered memory service");
                assert!(memory_pid.is_some() && memory_polls < 1024);
                assert_eq!(command, frame(MEMORY_POLL, REQUEST_PORT, &[]));
                memory_polls += 1;
                let ready = if memory_request.is_none() && !memory_reported {
                    if let Some(request) = service.pending.lock().unwrap().take() {
                        memory_request = Some(request);
                        1
                    } else {
                        0
                    }
                } else {
                    0
                };
                frame(OK, REQUEST_PORT, &[ready])
            }
            MEMORY_BEGIN => {
                assert!(memory_request.is_some() && !memory_reported);
                let total = u32::from_le_bytes(command[9..13].try_into().unwrap()) as usize;
                assert_eq!(
                    command,
                    frame(MEMORY_BEGIN, REQUEST_PORT, &(total as u32).to_le_bytes())
                );
                assert!(total > 0 && total <= MEMORY_REPLY_LIMIT);
                memory_reply = Some((Vec::with_capacity(total), total));
                frame(OK, REQUEST_PORT, &[])
            }
            MEMORY_CHUNK => {
                let size = u32::from_le_bytes(command[5..9].try_into().unwrap()) as usize;
                assert!(size > 0 && size <= MAX);
                let payload = &command[9..9 + size];
                assert_eq!(command, frame(MEMORY_CHUNK, REQUEST_PORT, payload));
                memory_chunks += 1;
                assert!(memory_chunks <= MEMORY_REPLY_LIMIT.div_ceil(MAX));
                let (buf, total) = memory_reply.as_mut().expect("No pending memory report");
                assert_eq!(size, (*total - buf.len()).min(MAX));
                buf.extend_from_slice(payload);
                if buf.len() == *total {
                    let bytes = buf.len();
                    let pid = memory_pid.unwrap();
                    let reports =
                        valid_process_reports(buf, pid).expect("Invalid child memory report");
                    let count = reports.reports.len();
                    memory_request.take().unwrap().reports_channel.send(reports);
                    memory_reply = None;
                    memory_reported = true;
                    eprintln!(
                        "startup_graph_memory=verified pid={pid} reports={count} bytes={bytes}"
                    );
                }
                frame(OK, REQUEST_PORT, &[])
            }
            FONT_TEMPLATES => {
                let size = u32::from_le_bytes(command[5..9].try_into().unwrap()) as usize;
                assert!(size <= MAX && font_requests < 8);
                let payload = &command[9..9 + size];
                assert_eq!(command, frame(FONT_TEMPLATES, REQUEST_PORT, payload));
                if font_requests == 0 {
                    check_font_query_refusals();
                }
                let (sender, receiver) = generic_channel::channel().unwrap();
                let message = font_query(payload, sender).expect("Invalid font query");
                fonts
                    .as_ref()
                    .expect("Unregistered font service")
                    .sender
                    .send(message)
                    .unwrap();
                let templates = receiver
                    .try_recv_timeout(Duration::from_secs(1))
                    .unwrap_or_else(|_| panic!("No font templates within 1 s"));
                let bytes = serde_json::to_vec(&templates).unwrap();
                assert!(!templates.is_empty() && bytes.len() <= FONT_REPLY_LIMIT);
                issued_fonts.extend(templates.iter().map(|font| font.identifier.clone()));
                assert!(issued_fonts.len() <= 64);
                let size = bytes.len() as u32;
                font_reply = Some((bytes, 0));
                font_requests += 1;
                frame(OK, REQUEST_PORT, &size.to_le_bytes())
            }
            FONT_INSTANCE => {
                let size = u32::from_le_bytes(command[5..9].try_into().unwrap()) as usize;
                assert!(size <= MAX && font_instances < 8);
                let payload = &command[9..9 + size];
                assert_eq!(command, frame(FONT_INSTANCE, REQUEST_PORT, payload));
                let (index, painter, size, options, platform): (usize, PainterId, _, _, _) =
                    serde_json::from_slice(payload).expect("Invalid font instance request");
                assert_eq!(
                    serde_json::to_vec(&(index, painter, size, options, platform)).unwrap(),
                    payload
                );
                let identifier = issued_fonts
                    .get(index)
                    .expect("Unissued font identifier")
                    .clone();
                let (sender, receiver) = generic_channel::channel().unwrap();
                let mut message = SystemFontServiceMessage::GetFontInstance(
                    painter,
                    identifier,
                    size,
                    options,
                    platform,
                    Vec::new(),
                    sender,
                );
                let service = fonts.as_ref().expect("Unregistered font service");
                let expected = *service.painter.lock().unwrap();
                assert!(valid_font_instance(&message, expected, &issued_fonts));
                if font_instances == 0 {
                    assert!(!valid_font_instance(&message, None, &issued_fonts));
                    assert!(!valid_font_instance(
                        &message,
                        Some(serde_json::from_str("0").unwrap()),
                        &issued_fonts
                    ));
                    assert!(!valid_font_instance(&message, expected, &[]));
                    let SystemFontServiceMessage::GetFontInstance(_, _, size, ..) = &mut message
                    else {
                        unreachable!();
                    };
                    let original = size.0;
                    size.0 = 0;
                    assert!(!valid_font_instance(&message, expected, &issued_fonts));
                    let SystemFontServiceMessage::GetFontInstance(_, _, size, ..) = &mut message
                    else {
                        unreachable!();
                    };
                    size.0 = original;
                    eprintln!("startup_graph_font_instance_refusals=4 verified=true");
                }
                service.sender.send(message).unwrap();
                let key = receiver
                    .try_recv_timeout(Duration::from_secs(1))
                    .unwrap_or_else(|_| panic!("No font instance within 1 s"));
                font_instances += 1;
                frame(OK, REQUEST_PORT, &serde_json::to_vec(&key).unwrap())
            }
            FONT_CHUNK => {
                let offset = u32::from_le_bytes(command[9..13].try_into().unwrap()) as usize;
                assert_eq!(
                    command,
                    frame(FONT_CHUNK, REQUEST_PORT, &(offset as u32).to_le_bytes())
                );
                let (bytes, cursor) = font_reply.as_mut().expect("No pending font reply");
                assert_eq!(offset, *cursor);
                let end = (*cursor + MAX).min(bytes.len());
                let reply = frame(OK, REQUEST_PORT, &bytes[*cursor..end]);
                *cursor = end;
                if end == bytes.len() {
                    font_reply = None;
                }
                reply
            }
            ALLOCATE => {
                assert!(allocated < 2);
                assert_eq!(command, frame(ALLOCATE, REQUEST_PORT, &[]));
                let (sender, receiver) = generic_channel::channel().unwrap();
                namespaces.send(PipelineNamespaceRequest(sender)).unwrap();
                output.write_all(&frame(OK, REQUEST_PORT, &[])).unwrap();
                wait_for_frame(&input, deadline).unwrap();
                input.read_exact(&mut command).unwrap();
                assert_eq!(command, frame(RECEIVE, REPLY_PORT, &[]));
                let id = receiver
                    .try_recv_timeout(Duration::from_secs(1))
                    .unwrap_or_else(|_| panic!("No worker namespace reply within 1 s"));
                allocated += 1;
                eprintln!("startup_graph_namespace_issued={}", id.0);
                frame(OK, REPLY_PORT, &id.0.to_le_bytes())
            }
            REFRESH => {
                let id = Uuid::from_slice(&command[9..25]).unwrap();
                assert_eq!(command, frame(REFRESH, REQUEST_PORT, id.as_bytes()));
                let sender = {
                    let state = services.lock().unwrap();
                    let blob = state.as_ref().expect("Unregistered Blob refresh");
                    assert_eq!(id, blob.id);
                    assert!(blob.tokens.len() < 64);
                    blob.service.as_ref().unwrap().refresh_sender.clone()
                };
                let (sender_reply, receiver) = generic_channel::channel().unwrap();
                sender
                    .send(CoreResourceMsg::RefreshTokenForFile(
                        BlobTokenRefreshRequest {
                            blob_id: id,
                            new_token_sender: sender_reply,
                        },
                    ))
                    .unwrap();
                let token = receiver
                    .try_recv_timeout(Duration::from_secs(1))
                    .unwrap_or_else(|_| panic!("No worker token refresh reply within 1 s"));
                assert!(
                    services
                        .lock()
                        .unwrap()
                        .as_mut()
                        .unwrap()
                        .tokens
                        .insert(token)
                );
                refreshed += 1;
                frame(OK, REQUEST_PORT, token.as_bytes())
            }
            REVOKE => {
                let id = Uuid::from_slice(&command[9..25]).unwrap();
                let token = Uuid::from_slice(&command[25..41]).unwrap();
                assert_eq!(
                    command,
                    frame(
                        REVOKE,
                        REQUEST_PORT,
                        &[id.as_bytes().as_slice(), token.as_bytes()].concat()
                    )
                );
                let sender = {
                    let mut state = services.lock().unwrap();
                    let blob = state.as_mut().expect("Unregistered Blob revocation");
                    assert_eq!(id, blob.id);
                    assert!(blob.tokens.remove(&token), "Unknown or retired Blob token");
                    blob.service.as_ref().unwrap().revoke_sender.clone()
                };
                sender
                    .send(CoreResourceMsg::RevokeTokenForFile(
                        BlobTokenRevocationRequest { blob_id: id, token },
                    ))
                    .unwrap();
                revoked += 1;
                frame(OK, REQUEST_PORT, &[])
            }
            RELEASE => {
                let size = u32::from_le_bytes(command[5..9].try_into().unwrap()) as usize;
                assert!(size <= MAX);
                let payload = &command[9..9 + size];
                assert_eq!(command, frame(RELEASE, REQUEST_PORT, payload));
                let (id, origin): (Uuid, ImmutableOrigin) =
                    serde_json::from_slice(payload).unwrap();
                {
                    let state = services.lock().unwrap();
                    let blob = state.as_ref().expect("Unregistered Blob release");
                    assert_eq!(id, blob.id);
                    assert_eq!(origin, blob.origin);
                }
                assert!(!released && allocated == 2);
                let (sender, receiver) = generic_channel::channel().unwrap();
                resource
                    .send(CoreResourceMsg::ToFileManager(
                        FileManagerThreadMsg::DecRef(id, origin, sender),
                    ))
                    .unwrap();
                let result: Result<(), BlobURLStoreError> = receiver
                    .try_recv_timeout(Duration::from_secs(1))
                    .unwrap_or_else(|_| panic!("No worker Blob release reply within 1 s"));
                released = result.is_ok();
                frame(OK, REQUEST_PORT, &serde_json::to_vec(&result).unwrap())
            }
            _ => panic!("Unknown worker service operation"),
        };
        output.write_all(&reply).unwrap();
    }
    assert!(
        disconnected,
        "Worker service operation limit reached before pipe closure"
    );
    assert_eq!(allocated, 2);
    assert!(font_reply.is_none());
    assert!(memory_reply.is_none());
    if memory.is_some() {
        assert!(
            memory_pid.is_some() && memory_reported,
            "Child memory report was not delivered"
        );
        drop(memory);
    }
    if fonts.is_some() {
        assert!(font_requests > 0 && font_instances > 0);
        eprintln!(
            "startup_graph_fonts=verified queries={font_requests} instances={font_instances}"
        );
    }
    assert!(released, "Worker Blob reference was not released");
    eprintln!("startup_graph_worker_blob_release=verified");
    assert!(refreshed > 0 && revoked > 0);
    eprintln!("startup_graph_worker_tokens=verified refreshed={refreshed} revoked={revoked}");
}

pub struct ChildServices {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl ChildServices {
    pub fn install(
        content: &mut servo_constellation::UnprivilegedContent,
        connection: Arc<Connection>,
        memory_relay: bool,
        mut advance: impl FnMut() + Send + 'static,
    ) -> Self {
        let native = content.prefs().accessibility_enabled;
        let servo_constellation::UnprivilegedContent::ScriptEventLoop(info) = content else {
            panic!("Expected worker script state");
        };
        let (sender, receiver) = generic_channel::ipc_channel().unwrap();
        let remote = std::mem::replace(
            &mut info.initial_script_state.resource_threads.core_thread,
            sender,
        );
        let (refresh, refreshes) = generic_channel::ipc_channel().unwrap();
        let (revoke, revocations) = generic_channel::ipc_channel().unwrap();
        let resource_connection = connection.clone();
        let font_connection = connection.clone();
        let memory_connection = connection.clone();
        let token_senders = (refresh.clone(), revoke.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let tokens = std::thread::spawn(move || {
            // Keep both channels open while shutdown joins the resource relay.
            let _token_senders = token_senders;
            while !stopped.load(Ordering::Acquire) {
                for receiver in [&refreshes, &revocations] {
                    match receiver.try_recv_timeout(Duration::from_millis(1)) {
                        Ok(CoreResourceMsg::RefreshTokenForFile(request)) => {
                            let reply = connection
                                .request(REFRESH, request.blob_id.as_bytes())
                                .unwrap();
                            request
                                .new_token_sender
                                .send(Uuid::from_slice(&reply).unwrap())
                                .unwrap();
                        }
                        Ok(CoreResourceMsg::RevokeTokenForFile(request)) => {
                            connection
                                .request(
                                    REVOKE,
                                    &[
                                        request.blob_id.as_bytes().as_slice(),
                                        request.token.as_bytes(),
                                    ]
                                    .concat(),
                                )
                                .unwrap();
                        }
                        Ok(_) => panic!("Unexpected worker token operation"),
                        Err(TryReceiveError::Empty) => (),
                        Err(TryReceiveError::ReceiveError(error)) => {
                            panic!("Worker token channel: {error}")
                        }
                    }
                }
            }
        });
        let stopped = stop.clone();
        let resources = std::thread::spawn(move || {
            let mut callbacks = 0;
            while !stopped.load(Ordering::Acquire) {
                let message = match receiver.try_recv_timeout(Duration::from_millis(10)) {
                    Ok(message) => message,
                    Err(TryReceiveError::Empty) => continue,
                    Err(TryReceiveError::ReceiveError(ReceiveError::Disconnected)) => break,
                    Err(TryReceiveError::ReceiveError(error)) => {
                        panic!("Worker resource channel: {error}")
                    }
                };
                let message = match message {
                    CoreResourceMsg::ToFileManager(FileManagerThreadMsg::DecRef(
                        id,
                        origin,
                        reply,
                    )) => {
                        let result = resource_connection
                            .request(RELEASE, &serde_json::to_vec(&(id, origin)).unwrap())
                            .unwrap();
                        let result: Result<(), BlobURLStoreError> =
                            serde_json::from_slice(&result).unwrap();
                        let successful = result.is_ok();
                        reply.send(result).unwrap();
                        assert!(successful, "Worker Blob release failed");
                        eprintln!("startup_graph_worker_blob_release=received");
                        continue;
                    }
                    CoreResourceMsg::Fetch(..)
                    | CoreResourceMsg::ToFileManager(FileManagerThreadMsg::GetTokenForFile(..)) => {
                        if callbacks != 0 {
                            advance();
                        }
                        callbacks += 1;
                        message
                    }
                    CoreResourceMsg::Cancel(_)
                    | CoreResourceMsg::ToFileManager(FileManagerThreadMsg::PromoteMemory(..)) => {
                        message
                    }
                    other => panic!("Unsupported worker resource message: {other:?}"),
                };
                if let CoreResourceMsg::ToFileManager(FileManagerThreadMsg::GetTokenForFile(
                    id,
                    reply,
                )) = message
                {
                    let (sender, receiver) = generic_channel::ipc_channel().unwrap();
                    remote
                        .send(CoreResourceMsg::ToFileManager(
                            FileManagerThreadMsg::GetTokenForFile(id, sender),
                        ))
                        .unwrap();
                    let mut received = receiver
                        .try_recv_timeout(Duration::from_secs(1))
                        .unwrap_or_else(|_| panic!("No worker Blob claim reply within 1 s"));
                    assert!(received.token.is_some());
                    received.refresh_sender = refresh.clone();
                    received.revoke_sender = revoke.clone();
                    reply.send(received).unwrap();
                    eprintln!("startup_graph_worker_claim=received");
                } else {
                    remote.send(message).unwrap();
                }
            }
            assert_eq!(callbacks, 5);
        });
        let mut threads = vec![resources, tokens];
        if native {
            let (sender, receiver) = generic_channel::ipc_channel().unwrap();
            info.initial_script_state.system_font_service.0 = sender;
            let stopped = stop.clone();
            threads.push(std::thread::spawn(move || {
                let mut issued_fonts = Vec::new();
                while !stopped.load(Ordering::Acquire) {
                    match receiver.try_recv_timeout(Duration::from_millis(10)) {
                        Ok(SystemFontServiceMessage::GetFontTemplates(
                            descriptor,
                            family,
                            reply,
                        )) => {
                            let payload = serde_json::to_vec(&(descriptor, family)).unwrap();
                            let result = font_connection.request(FONT_TEMPLATES, &payload).unwrap();
                            let templates: Vec<FontTemplate> =
                                serde_json::from_slice(&result).unwrap();
                            issued_fonts
                                .extend(templates.iter().map(|font| font.identifier.clone()));
                            reply.send(templates).unwrap();
                        }
                        Ok(SystemFontServiceMessage::GetFontInstance(
                            painter,
                            identifier,
                            size,
                            options,
                            platform,
                            variations,
                            reply,
                        )) => {
                            assert!(variations.is_empty());
                            let index = issued_fonts
                                .iter()
                                .position(|font| *font == identifier)
                                .expect("Unissued local font identifier");
                            let payload =
                                serde_json::to_vec(&(index, painter, size, options, platform))
                                    .unwrap();
                            assert!(
                                payload.len() <= MAX,
                                "Font instance request has {} bytes",
                                payload.len()
                            );
                            let result = font_connection.request(FONT_INSTANCE, &payload).unwrap();
                            reply
                                .send(serde_json::from_slice(&result).unwrap())
                                .unwrap();
                        }
                        Err(TryReceiveError::Empty) => (),
                        Err(TryReceiveError::ReceiveError(ReceiveError::Disconnected)) => break,
                        Ok(other) => panic!("Unsupported font service request: {other:?}"),
                        Err(TryReceiveError::ReceiveError(error)) => {
                            panic!("Font service channel: {error}")
                        }
                    }
                }
            }));
        }
        if memory_relay {
            let (prof_tx, prof_rx) = generic_channel::ipc_channel().unwrap();
            info.initial_script_state.memory_profiler_sender = ProfilerChan(prof_tx.clone());
            let stopped = stop.clone();
            let profiler_thread = std::thread::spawn(move || {
                profile::mem::Profiler::new(prof_rx).start();
            });
            threads.push(std::thread::spawn(move || {
                memory_connection
                    .request(MEMORY_READY, &std::process::id().to_le_bytes())
                    .unwrap();
                let mut reported = false;
                while !stopped.load(Ordering::Acquire) {
                    if !reported {
                        match memory_connection.request(MEMORY_POLL, &[]) {
                            Ok(reply) if reply == [0] => (),
                            Ok(reply) if reply == [1] => {
                                let (cb, rx) = GenericCallback::new_blocking().unwrap();
                                prof_tx.send(ProfilerMsg::Report(cb)).unwrap();
                                let result: MemoryReportResult =
                                    rx.try_recv_timeout(Duration::from_secs(2)).unwrap_or_else(
                                        |_| panic!("Child memory report timeout or disconnect"),
                                    );
                                assert_eq!(result.results.len(), 1);
                                let report = result.results.into_iter().next().unwrap();
                                assert_eq!(report.pid, std::process::id());
                                assert!(
                                    !report.reports.is_empty()
                                        && report.reports.len() <= MAX_REPORTS
                                );
                                let payload = serde_json::to_vec(&ProcessReports {
                                    pid: report.pid,
                                    reports: report.reports,
                                })
                                .unwrap();
                                memory_connection.request(MEMORY_BEGIN, &payload).unwrap();
                                reported = true;
                            }
                            Ok(other) => panic!("Unexpected memory poll reply: {other:?}"),
                            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => break,
                            Err(error) => panic!("Memory poll pipe: {error:?}"),
                        }
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                let _ = prof_tx.send(ProfilerMsg::Exit);
                profiler_thread.join().unwrap();
            }));
        }
        Self { stop, threads }
    }

    pub fn finish(self) {
        self.stop.store(true, Ordering::Release);
        for thread in self.threads {
            thread.join().unwrap();
        }
        eprintln!("startup_graph_worker_services=joined");
    }
}
