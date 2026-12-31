use serde::Serialize;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};
use webview2_com::{
    BytesReceivedChangedEventHandler, DownloadStartingEventHandler,
    Microsoft::Web::WebView2::Win32::*, StateChangedEventHandler,
};
use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::Shell::{
            FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST,
            FileSaveDialog, IFileSaveDialog, SIGDN_FILESYSPATH,
        },
    },
    core::{HSTRING, Interface, PWSTR},
};
use wry::{WebView, WebViewExtWindows};

const MAX_ENTRIES: usize = 100;
const MAX_ACTIVE: usize = 8;

#[derive(Clone, Serialize)]
pub struct Download {
    pub id: u64,
    pub name: String,
    pub source: String,
    pub received: u64,
    pub total: Option<u64>,
    pub state: String,
    pub detail: Option<String>,
    #[serde(skip)]
    path: PathBuf,
    #[serde(skip)]
    view_id: u64,
}

impl Download {
    fn active(&self) -> bool {
        self.state == "choosing" || self.state == "downloading"
    }
}

struct Prompt {
    id: u64,
    args: ICoreWebView2DownloadStartingEventArgs,
    deferral: ICoreWebView2Deferral,
}

impl Drop for Prompt {
    fn drop(&mut self) {
        // SAFETY: the deferral stays on its owning UI thread, including error paths.
        unsafe {
            let _ = self.deferral.Complete();
        }
    }
}

struct Transfer {
    operation: ICoreWebView2DownloadOperation,
    bytes_token: i64,
    state_token: i64,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        // SAFETY: unregister before releasing the last tracked operation reference.
        unsafe {
            let _ = self.operation.remove_BytesReceivedChanged(self.bytes_token);
            let _ = self.operation.remove_StateChanged(self.state_token);
        }
    }
}

struct Store {
    entries: Vec<Download>,
    transfers: HashMap<u64, Transfer>,
    prompts: VecDeque<Prompt>,
    next_id: u64,
    next_view: u64,
    retained: Vec<(u64, WebView)>,
    selecting: bool,
    error: Option<String>,
    notify: Rc<dyn Fn()>,
    last_update: Instant,
}

#[derive(Clone)]
pub struct Manager(Rc<RefCell<Store>>);

impl Manager {
    pub fn new(notify: impl Fn() + 'static) -> Self {
        Self(Rc::new(RefCell::new(Store {
            entries: vec![],
            transfers: HashMap::new(),
            prompts: VecDeque::new(),
            next_id: 1,
            next_view: 1,
            retained: vec![],
            selecting: false,
            error: None,
            notify: Rc::new(notify),
            last_update: Instant::now(),
        })))
    }

    pub fn entries(&self) -> Vec<Download> {
        self.0.borrow().entries.clone()
    }

    pub fn active(&self) -> usize {
        self.0
            .borrow()
            .entries
            .iter()
            .filter(|entry| entry.active())
            .count()
    }

    pub fn take_error(&self) -> Option<String> {
        self.0.borrow_mut().error.take()
    }

    fn changed(&self, force: bool) {
        let mut store = self.0.borrow_mut();
        if !force && store.last_update.elapsed() < Duration::from_millis(250) {
            return;
        }
        store.last_update = Instant::now();
        let notify = store.notify.clone();
        drop(store);
        notify();
    }

    pub fn attach(&self, view: &WebView) -> Result<u64, String> {
        let mut store = self.0.borrow_mut();
        let view_id = store.next_view;
        store.next_view = view_id
            .checked_add(1)
            .ok_or("Download source identifier limit reached.")?;
        drop(store);
        let weak = Rc::downgrade(&self.0);
        // SAFETY: WebView2 and all captured state live on the application UI thread.
        unsafe {
            view.webview()
                .cast::<ICoreWebView2_4>()
                .map_err(|error| error.to_string())?
                .add_DownloadStarting(
                    &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                        if let Some(args) = args {
                            args.SetHandled(true)?;
                            args.SetCancel(true)?;
                            let Some(store) = weak.upgrade() else {
                                return Ok(());
                            };
                            let manager = Manager(store);
                            if let Err(error) = manager.start(args, view_id) {
                                manager.0.borrow_mut().error =
                                    Some(format!("Cannot start download: {error}"));
                                manager.changed(true);
                            }
                        }
                        Ok(())
                    })),
                    &mut 0,
                )
                .map(|_| view_id)
                .map_err(|error| error.to_string())
        }
    }

    unsafe fn start(
        &self,
        args: ICoreWebView2DownloadStartingEventArgs,
        view_id: u64,
    ) -> windows::core::Result<()> {
        // SAFETY: all download interfaces were obtained on this UI thread.
        let operation = unsafe { args.DownloadOperation()? };
        if self.active() >= MAX_ACTIVE {
            self.0.borrow_mut().error =
                Some("Eight downloads are already active. Finish or cancel one first.".into());
            self.changed(true);
            return Ok(());
        }
        // SAFETY: called only by the native download event; cancellation is set before deferring.
        unsafe {
            let mut name = PWSTR::null();
            args.ResultFilePath(&mut name)?;
            let path = PathBuf::from(webview2_com::take_pwstr(name));
            let mut uri = PWSTR::null();
            operation.Uri(&mut uri)?;
            let source = crate::engine::origin(&webview2_com::take_pwstr(uri));
            let id = self.0.borrow().next_id;
            let next_id = id
                .checked_add(1)
                .ok_or_else(windows::core::Error::from_thread)?;
            let deferral = args.GetDeferral()?;
            let prompt = Prompt { id, args, deferral };
            let mut transfer = Transfer {
                operation: operation.clone(),
                bytes_token: 0,
                state_token: 0,
            };
            let weak = Rc::downgrade(&self.0);
            operation.add_BytesReceivedChanged(
                &BytesReceivedChangedEventHandler::create(Box::new(move |operation, _| {
                    if let (Some(store), Some(operation)) = (weak.upgrade(), operation) {
                        Manager(store).refresh(id, &operation);
                    }
                    Ok(())
                })),
                &mut transfer.bytes_token,
            )?;
            let weak = Rc::downgrade(&self.0);
            operation.add_StateChanged(
                &StateChangedEventHandler::create(Box::new(move |operation, _| {
                    if let (Some(store), Some(operation)) = (weak.upgrade(), operation) {
                        Manager(store).refresh(id, &operation);
                    }
                    Ok(())
                })),
                &mut transfer.state_token,
            )?;
            let mut store = self.0.borrow_mut();
            if store.entries.len() >= MAX_ENTRIES
                && let Some(index) = store.entries.iter().rposition(|entry| !entry.active())
            {
                store.entries.remove(index);
            }
            store.next_id = next_id;
            store.entries.insert(
                0,
                Download {
                    id,
                    name: file_name(&path),
                    source,
                    received: 0,
                    total: None,
                    state: "choosing".into(),
                    detail: None,
                    path: PathBuf::new(),
                    view_id,
                },
            );
            store.transfers.insert(id, transfer);
            store.prompts.push_back(prompt);
            drop(store);
            self.changed(true);
            Ok(())
        }
    }

    fn refresh(&self, id: u64, operation: &ICoreWebView2DownloadOperation) {
        // SAFETY: event senders are borrowed on their owning UI thread.
        let result = unsafe {
            let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
            let mut received = 0;
            let mut total = 0;
            let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
            operation
                .State(&mut state)
                .and_then(|_| operation.BytesReceived(&mut received))
                .and_then(|_| operation.TotalBytesToReceive(&mut total))
                .and_then(|_| operation.InterruptReason(&mut reason))
                .map(|_| (state, received, total, reason))
        };
        let mut store = self.0.borrow_mut();
        let Some(entry) = store.entries.iter_mut().find(|entry| entry.id == id) else {
            return;
        };
        let unreadable = result.is_err();
        let mut stop = unreadable;
        match result {
            Ok((state, received, total, reason)) => {
                entry.received = entry.received.max(received.max(0) as u64);
                if total > 0 {
                    entry.total = Some(total as u64);
                }
                if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                    entry.state = "completed".into();
                } else if state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED
                    || reason != COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE
                {
                    // WebView2 can report an interruption before its state leaves IN_PROGRESS.
                    stop = state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS;
                    if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED {
                        entry.state = "cancelled".into();
                    } else {
                        entry.state = "interrupted".into();
                        entry.detail = Some(interrupt_message(reason).into());
                    }
                }
            }
            Err(error) => {
                entry.state = "interrupted".into();
                entry.detail = Some(format!("Cannot read transfer status: {error}"));
            }
        }
        let terminal = !entry.active();
        let transfer = terminal.then(|| store.transfers.remove(&id)).flatten();
        drop(store);
        drop(transfer);
        if stop {
            // SAFETY: stop failed transfers after unregistering their callbacks.
            unsafe {
                let _ = operation.Cancel();
            }
        }
        self.changed(terminal);
    }

    pub fn pending(&self) -> Option<Download> {
        let store = self.0.borrow();
        let id = store.prompts.front()?.id;
        store.entries.iter().find(|entry| entry.id == id).cloned()
    }

    pub fn close_view(&self, view_id: u64, view: WebView) -> Result<(), String> {
        if self
            .0
            .borrow()
            .entries
            .iter()
            .any(|entry| entry.view_id == view_id && entry.active())
        {
            let hidden = view.set_visible(false).map_err(|error| error.to_string());
            let sleeping = crate::memory::apply(&view, crate::memory::Activity::Background, |_| {});
            self.0.borrow_mut().retained.push((view_id, view));
            hidden.and(sleeping)?;
        }
        Ok(())
    }

    pub fn reap(&self) {
        let mut store = self.0.borrow_mut();
        let mut finished = vec![];
        for (id, view) in std::mem::take(&mut store.retained) {
            if store
                .entries
                .iter()
                .any(|entry| entry.view_id == id && entry.active())
            {
                store.retained.push((id, view));
            } else {
                finished.push(view);
            }
        }
        drop(store);
        // Drop controllers outside native callbacks and RefCell borrows.
        drop(finished);
    }

    pub fn retained_views(&self) -> usize {
        self.0.borrow().retained.len()
    }

    pub fn prompt(&self, window: &tao::window::Window) -> Result<(), String> {
        use tao::platform::windows::WindowExtWindows;
        if self.0.borrow().selecting {
            return Ok(());
        }
        let Some(entry) = self.pending() else {
            return Ok(());
        };
        self.0.borrow_mut().selecting = true;
        let destination = choose_destination(HWND(window.hwnd() as _), &entry);
        self.0.borrow_mut().selecting = false;
        match destination {
            Ok(path) => self.resolve(entry.id, path),
            Err(error) => {
                self.resolve(entry.id, None)?;
                Err(format!("Cannot show Save dialog: {error}"))
            }
        }
    }

    pub fn resolve(&self, id: u64, destination: Option<PathBuf>) -> Result<(), String> {
        let mut store = self.0.borrow_mut();
        let index = store
            .prompts
            .iter()
            .position(|prompt| prompt.id == id)
            .ok_or("Download is no longer waiting for a destination.")?;
        let prompt = store.prompts.remove(index).unwrap();
        drop(store);
        let result = (|| {
            if let Some(path) = &destination {
                if !path.is_absolute() || path.is_dir() || !path.parent().is_some_and(Path::is_dir)
                {
                    return Err("Choose an existing folder and an absolute file path.".to_string());
                }
                // SAFETY: destination comes from the native save dialog (or isolated probe).
                unsafe {
                    prompt
                        .args
                        .SetResultFilePath(&HSTRING::from(path.as_path()))
                        .map_err(|e| e.to_string())?;
                    prompt.args.SetCancel(false).map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        })();
        let mut store = self.0.borrow_mut();
        if let Some(entry) = store.entries.iter_mut().find(|entry| entry.id == id) {
            if let Some(path) = destination.filter(|_| result.is_ok()) {
                entry.name = file_name(&path);
                entry.path = path;
                entry.state = "downloading".into();
            } else {
                entry.state = if result.is_ok() {
                    "cancelled"
                } else {
                    "interrupted"
                }
                .into();
                entry.detail = result.as_ref().err().cloned();
            }
        }
        drop(store);
        drop(prompt);
        let operation = self
            .0
            .borrow()
            .transfers
            .get(&id)
            .map(|transfer| transfer.operation.clone());
        if let Some(operation) = operation {
            self.refresh(id, &operation);
        }
        self.changed(true);
        result
    }

    pub fn cancel(&self, id: u64) -> Result<(), String> {
        if self.0.borrow().prompts.iter().any(|prompt| prompt.id == id) {
            return self.resolve(id, None);
        }
        let operation = self
            .0
            .borrow()
            .transfers
            .get(&id)
            .map(|transfer| transfer.operation.clone())
            .ok_or("Download is no longer active.")?;
        // SAFETY: a tracked operation belongs to this UI thread.
        unsafe {
            operation.Cancel().map_err(|error| error.to_string())?;
        }
        self.refresh(id, &operation);
        Ok(())
    }

    pub fn clear_finished(&self) {
        self.0.borrow_mut().entries.retain(Download::active);
        self.changed(true);
    }

    pub fn reveal(&self, id: u64) -> Result<(), String> {
        let store = self.0.borrow();
        let entry = store
            .entries
            .iter()
            .find(|entry| entry.id == id && entry.state == "completed")
            .ok_or("Only completed downloads can be shown in a folder.")?;
        if !entry.path.is_file() {
            return Err("The downloaded file was moved or removed.".into());
        }
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", entry.path.display()))
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Cannot open file location: {error}"))
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .filter(|name| !name.is_empty())
        .map_or_else(
            || "Download".into(),
            |name| name.to_string_lossy().into_owned(),
        )
}

fn interrupt_message(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> &'static str {
    match reason {
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED => {
            "The selected folder does not allow this file to be saved."
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE => {
            "There is not enough free disk space."
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS => {
            "Windows blocked the file as unsafe."
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY => {
            "The file was blocked by your security settings."
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT => {
            "The download timed out. Try again from the original page."
        }
        _ => "The download was interrupted. Try again from the original page.",
    }
}

fn choose_destination(owner: HWND, entry: &Download) -> windows::core::Result<Option<PathBuf>> {
    // SAFETY: the UI thread is COM-initialized by WebView2; the native dialog owns its modal lifetime.
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()?
                | FOS_OVERWRITEPROMPT
                | FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST
                | FOS_NOCHANGEDIR,
        )?;
        dialog.SetFileName(&HSTRING::from(&entry.name))?;
        dialog.SetTitle(&HSTRING::from(format!("Save download — {}", entry.source)))?;
        if let Err(error) = dialog.Show(Some(owner)) {
            if error.code() == windows::core::HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Ok(None);
            }
            return Err(error);
        }
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        Ok(Some(PathBuf::from(webview2_com::take_pwstr(path))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_the_list_keeps_live_transfers_and_never_deletes_files() {
        let manager = Manager::new(|| {});
        let path =
            std::env::temp_dir().join(format!("volteia-download-test-{}", rand::random::<u64>()));
        std::fs::write(&path, b"keep this file").unwrap();
        for (id, state) in [
            (1, "choosing"),
            (2, "downloading"),
            (3, "completed"),
            (4, "cancelled"),
            (5, "interrupted"),
        ] {
            manager.0.borrow_mut().entries.push(Download {
                id,
                state: state.into(),
                name: "file".into(),
                source: "http://127.0.0.1".into(),
                received: 0,
                total: None,
                detail: None,
                path: path.clone(),
                view_id: 1,
            });
        }
        assert_eq!(manager.active(), 2);
        assert!(manager.reveal(2).is_err());
        manager.clear_finished();
        assert_eq!(
            manager
                .entries()
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"keep this file");
        assert!(
            !serde_json::to_string(&manager.entries())
                .unwrap()
                .contains(&path.to_string_lossy().to_string())
        );
        std::fs::remove_file(path).unwrap();
    }
}
