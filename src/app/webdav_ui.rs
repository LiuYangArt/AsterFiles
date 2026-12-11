//! WebDAV locations, transfers, write operations, and commands kept out of the local path pipeline.
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use slint::ComponentHandle;

use crate::{
    domain::{
        EntryKind, NavigationKind, NavigationLocation, TabId, WebDavEntry, WebDavPlace,
        file_operations::{ConflictAction, ConflictDecision, OperationId},
        name_validation,
    },
    i18n::{Language, Texts},
    network::{NetworkLocationCatalog, NetworkTarget, WebDavConnection},
    platform,
    webdav::{self, Endpoint, Failure, ResourcePath},
};

use super::{
    AppState, DirectoryRequest, PendingFocusAction, PendingWebDavFocus, RefreshRegions,
    SharedSessions, WebDavClipboardItem, refresh_all_windows, refresh_operation_badges,
    rename_submission, show_centered_dialog, submit_webdav_navigation, window_ui,
};

pub(super) const TRANSFER_ID_BASE: u64 = 1_600_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoteJobKind {
    Download,
    Upload,
    CreateFolder,
    Rename,
    Move,
    Copy,
    Delete,
}

impl RemoteJobKind {
    fn title(self, language: Language) -> &'static str {
        match (language, self) {
            (Language::Chinese, Self::Download) => "下载",
            (Language::English, Self::Download) => "Download",
            (Language::Chinese, Self::Upload) => "上传",
            (Language::English, Self::Upload) => "Upload",
            (Language::Chinese, Self::CreateFolder) => "新建文件夹",
            (Language::English, Self::CreateFolder) => "New folder",
            (Language::Chinese, Self::Rename) => "重命名",
            (Language::English, Self::Rename) => "Rename",
            (Language::Chinese, Self::Move) => "移动",
            (Language::English, Self::Move) => "Move",
            (Language::Chinese, Self::Copy) => "复制",
            (Language::English, Self::Copy) => "Copy",
            (Language::Chinese, Self::Delete) => "永久删除",
            (Language::English, Self::Delete) => "Delete permanently",
        }
    }

    fn running_text(self, language: Language) -> &'static str {
        match (language, self) {
            (Language::Chinese, Self::Download) => "正在下载",
            (Language::English, Self::Download) => "Downloading",
            (Language::Chinese, Self::Upload) => "正在上传",
            (Language::English, Self::Upload) => "Uploading",
            (Language::Chinese, Self::CreateFolder) => "正在新建文件夹",
            (Language::English, Self::CreateFolder) => "Creating folder",
            (Language::Chinese, Self::Rename) => "正在重命名",
            (Language::English, Self::Rename) => "Renaming",
            (Language::Chinese, Self::Move) => "正在移动",
            (Language::English, Self::Move) => "Moving",
            (Language::Chinese, Self::Copy) => "正在复制",
            (Language::English, Self::Copy) => "Copying",
            (Language::Chinese, Self::Delete) => "正在删除",
            (Language::English, Self::Delete) => "Deleting",
        }
    }
}

#[derive(Clone)]
struct Transfer {
    id: u64,
    kind: RemoteJobKind,
    title: String,
    destination: String,
    current: String,
    bytes: u64,
    total_bytes: Option<u64>,
    state: i32,
    message: String,
    cancel: Arc<AtomicBool>,
    started: Instant,
    auto_open_pending: bool,
}

struct RemoteConflict {
    job_id: u64,
    source_text: String,
    destination_text: String,
    response: mpsc::Sender<ConflictDecision>,
    presented: bool,
}

fn transfers() -> &'static Mutex<Vec<Transfer>> {
    static TRANSFERS: Mutex<Vec<Transfer>> = Mutex::new(Vec::new());
    &TRANSFERS
}

fn conflicts() -> &'static Mutex<Vec<RemoteConflict>> {
    static CONFLICTS: Mutex<Vec<RemoteConflict>> = Mutex::new(Vec::new());
    &CONFLICTS
}

fn next_transfer_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(TRANSFER_ID_BASE);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn transfer_rows(language: Language) -> Vec<super::OperationRow> {
    let Ok(jobs) = transfers().lock() else {
        return Vec::new();
    };
    let texts = Texts::new(language);
    jobs.iter()
        .map(|job| {
            let (progress, progress_known, percent, transferred) = match job.total_bytes {
                Some(total) if total > 0 => {
                    let ratio = (job.bytes as f64 / total as f64).clamp(0.0, 1.0) as f32;
                    let pct = (ratio * 100.0).round() as u32;
                    (
                        ratio,
                        true,
                        format!("{pct}%"),
                        format!(
                            "{} / {}",
                            texts.size(Some(job.bytes)),
                            texts.size(Some(total))
                        ),
                    )
                }
                _ => (
                    0.0,
                    false,
                    String::new(),
                    if job.bytes > 0 {
                        texts.size(Some(job.bytes))
                    } else {
                        String::new()
                    },
                ),
            };
            let is_failure = matches!(job.state, 7 | 8);
            super::OperationRow {
                id: job.id as i32,
                title: job.kind.title(language).into(),
                status: job.message.clone().into(),
                queue: String::new().into(),
                origin: String::new().into(),
                failure_summary: if is_failure {
                    job.message.clone().into()
                } else {
                    String::new().into()
                },
                accessible_label: job.title.clone().into(),
                source_line: job.title.clone().into(),
                destination_line: job.destination.clone().into(),
                current_item_line: job.current.clone().into(),
                percent: percent.into(),
                file_progress: transferred.clone().into(),
                transferred: transferred.into(),
                speed: String::new().into(),
                eta: "—".into(),
                progress,
                progress_known,
                state: job.state,
                paused: false,
                pause_pending: false,
                cancel_pending: job.state == 4,
                can_pause: false,
                can_cancel: matches!(job.state, 2 | 9),
                can_retry: false,
            }
        })
        .collect()
}

pub(super) fn is_remote_operation_id(id: u64) -> bool {
    id >= TRANSFER_ID_BASE
}

pub(super) fn cancel_transfer(id: u64) -> bool {
    let cancelled = {
        let Ok(mut jobs) = transfers().lock() else {
            return false;
        };
        let Some(job) = jobs
            .iter_mut()
            .find(|job| job.id == id && matches!(job.state, 2 | 4 | 9))
        else {
            return false;
        };
        job.cancel.store(true, Ordering::Release);
        job.state = 4;
        true
    };
    if cancelled && let Ok(mut queue) = conflicts().lock() {
        queue.retain(|conflict| {
            if conflict.job_id == id {
                let _ = conflict.response.send(ConflictDecision {
                    action: ConflictAction::Skip,
                    apply_to_all: false,
                });
                false
            } else {
                true
            }
        });
    }
    cancelled
}

pub(super) fn cancel_all() {
    let ids = transfers()
        .lock()
        .ok()
        .map(|jobs| {
            jobs.iter()
                .filter(|job| matches!(job.state, 2 | 4 | 9))
                .map(|job| job.id)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for id in ids {
        let _ = cancel_transfer(id);
    }
}

pub(super) fn has_transfer() -> bool {
    transfers().lock().is_ok_and(|jobs| !jobs.is_empty())
}

pub(super) fn has_active_transfer() -> bool {
    transfers()
        .lock()
        .is_ok_and(|jobs| jobs.iter().any(|job| matches!(job.state, 2 | 4 | 9)))
}

pub(super) fn should_auto_open_operation_window() -> bool {
    let Ok(mut jobs) = transfers().lock() else {
        return false;
    };
    let mut open = false;
    for job in jobs.iter_mut() {
        let show_while_running = matches!(
            job.kind,
            RemoteJobKind::Download
                | RemoteJobKind::Upload
                | RemoteJobKind::Copy
                | RemoteJobKind::Move
                | RemoteJobKind::Delete
        );
        if show_while_running
            && matches!(job.state, 2 | 4 | 9)
            && job.started.elapsed() >= Duration::from_millis(800)
        {
            open = true;
        }
        if job.auto_open_pending {
            job.auto_open_pending = false;
            open = true;
        }
    }
    open
}

pub(super) fn dismiss_finished_transfers() {
    let Ok(mut jobs) = transfers().lock() else {
        return;
    };
    jobs.retain(|job| matches!(job.state, 2 | 4 | 9));
}

pub(super) fn take_pending_conflict() -> Option<(u64, String, String)> {
    let mut queue = conflicts().lock().ok()?;
    let pending = queue.iter_mut().find(|item| !item.presented)?;
    pending.presented = true;
    Some((
        pending.job_id,
        pending.source_text.clone(),
        pending.destination_text.clone(),
    ))
}

pub(super) fn resolve_conflict(id: u64, decision: ConflictDecision) -> bool {
    let Ok(mut queue) = conflicts().lock() else {
        return false;
    };
    let Some(index) = queue.iter().position(|item| item.job_id == id) else {
        return false;
    };
    let conflict = queue.remove(index);
    let _ = conflict.response.send(decision);
    if let Ok(mut jobs) = transfers().lock()
        && let Some(job) = jobs.iter_mut().find(|job| job.id == id && job.state == 9)
    {
        job.state = 2;
    }
    true
}

pub(super) fn prune_finished_transfers() {
    let Ok(mut jobs) = transfers().lock() else {
        return;
    };
    // Completed and cancelled tasks clear immediately; failed items remain visible until dismissed.
    jobs.retain(|job| matches!(job.state, 2 | 4 | 7 | 8 | 9));
}

fn push_job(
    kind: RemoteJobKind,
    title: String,
    destination: String,
    total_bytes: Option<u64>,
    language: Language,
) -> (u64, Arc<AtomicBool>) {
    let id = next_transfer_id();
    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut jobs) = transfers().lock() {
        jobs.push(Transfer {
            id,
            kind,
            title: title.clone(),
            destination,
            current: title,
            bytes: 0,
            total_bytes,
            state: 2,
            message: kind.running_text(language).to_owned(),
            cancel: cancel.clone(),
            started: Instant::now(),
            auto_open_pending: false,
        });
    }
    (id, cancel)
}

fn push_failed_job(kind: RemoteJobKind, title: String, message: String) -> u64 {
    let id = next_transfer_id();
    if let Ok(mut jobs) = transfers().lock() {
        jobs.push(Transfer {
            id,
            kind,
            title,
            destination: String::new(),
            current: String::new(),
            bytes: 0,
            total_bytes: None,
            state: 8,
            message,
            cancel: Arc::new(AtomicBool::new(false)),
            started: Instant::now(),
            auto_open_pending: true,
        });
    }
    id
}

fn update_job_progress(id: u64, bytes: u64, total_bytes: Option<u64>, current: &str) {
    let Ok(mut jobs) = transfers().lock() else {
        return;
    };
    if let Some(job) = jobs.iter_mut().find(|job| job.id == id) {
        job.bytes = bytes;
        if let Some(total) = total_bytes {
            job.total_bytes = Some(total);
        }
        job.current = current.to_owned();
    }
}

fn finish_job(id: u64, kind: RemoteJobKind, result: Result<(), Failure>, language: Language) {
    if let Ok(mut queue) = conflicts().lock() {
        queue.retain(|item| item.job_id != id);
    }
    if let Ok(mut jobs) = transfers().lock() {
        match result {
            Ok(()) | Err(Failure::Cancelled) => {
                jobs.retain(|job| job.id != id);
            }
            Err(ref error) => {
                if let Some(job) = jobs.iter_mut().find(|job| job.id == id) {
                    job.state = 8;
                    job.message = failure_text(language, error);
                    job.auto_open_pending = kind != RemoteJobKind::Rename;
                }
            }
        }
    }
}

fn ask_remote_conflict(
    id: u64,
    cancel: &AtomicBool,
    defaults: &mut HashMap<bool, ConflictAction>,
    is_directory: bool,
    source_text: String,
    destination_text: String,
) -> ConflictAction {
    if let Some(action) = defaults.get(&is_directory).copied() {
        return action;
    }
    if cancel.load(Ordering::Acquire) {
        return ConflictAction::Skip;
    }
    let (tx, rx) = mpsc::channel();
    if let Ok(mut queue) = conflicts().lock() {
        queue.push(RemoteConflict {
            job_id: id,
            source_text,
            destination_text,
            response: tx,
            presented: false,
        });
    }
    if let Ok(mut jobs) = transfers().lock()
        && let Some(job) = jobs.iter_mut().find(|job| job.id == id)
    {
        job.state = 9;
    }
    loop {
        if cancel.load(Ordering::Acquire) {
            return ConflictAction::Skip;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(decision) => {
                if decision.apply_to_all {
                    defaults.insert(is_directory, decision.action);
                }
                return decision.action;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return ConflictAction::Skip,
        }
    }
}

pub(super) fn configure_dialog(ui: &super::WebDavLocationWindow, language: Language, dark: bool) {
    ui.set_dark_theme(dark);
    ui.set_error_text("".into());
    match language {
        Language::Chinese => {
            ui.set_title_text(if ui.get_location_id().is_empty() {
                "添加 WebDAV 位置".into()
            } else {
                "编辑 WebDAV 位置".into()
            });
            ui.set_name_label("显示名称".into());
            ui.set_host_label("主机".into());
            ui.set_port_label("端口".into());
            ui.set_root_label("根路径".into());
            ui.set_user_label("用户名".into());
            ui.set_password_label("密码".into());
            ui.set_https_label("使用 HTTPS".into());
            ui.set_cancel_text("取消".into());
            ui.set_save_text("保存".into());
            ui.set_close_text("关闭".into());
        }
        Language::English => {
            ui.set_title_text(if ui.get_location_id().is_empty() {
                "Add WebDAV location".into()
            } else {
                "Edit WebDAV location".into()
            });
            ui.set_name_label("Display name".into());
            ui.set_host_label("Host".into());
            ui.set_port_label("Port".into());
            ui.set_root_label("Root path".into());
            ui.set_user_label("Username".into());
            ui.set_password_label("Password".into());
            ui.set_https_label("Use HTTPS".into());
            ui.set_cancel_text("Cancel".into());
            ui.set_save_text("Save".into());
            ui.set_close_text("Close".into());
        }
    }
}

pub(super) fn show_new_dialog(
    ui: &super::WebDavLocationWindow,
    owner: &super::AppWindow,
    app: &AppState,
) {
    ui.set_location_id("".into());
    ui.set_name("".into());
    ui.set_host("".into());
    ui.set_port("443".into());
    ui.set_root("/".into());
    ui.set_username("".into());
    ui.set_password("".into());
    ui.set_https(true);
    configure_dialog(ui, app.language, app.dark_theme());
    show_centered_dialog(owner, ui);
}

pub(super) fn show_edit_dialog(
    ui: &super::WebDavLocationWindow,
    owner: &super::AppWindow,
    app: &AppState,
    id: u64,
) {
    let Some(location) = app
        .network_locations
        .iter()
        .find(|location| location.id == id)
    else {
        return;
    };
    let NetworkTarget::WebDav(connection) = &location.target else {
        return;
    };
    ui.set_location_id(id.to_string().into());
    ui.set_name(location.display_name.clone().into());
    ui.set_host(connection.host.clone().into());
    ui.set_port(connection.port.to_string().into());
    ui.set_root(connection.root.clone().into());
    ui.set_username(connection.username.clone().into());
    ui.set_password("".into());
    ui.set_https(connection.https);
    configure_dialog(ui, app.language, app.dark_theme());
    show_centered_dialog(owner, ui);
}

pub(super) fn save_from_dialog(ui: &super::WebDavLocationWindow, app: &mut AppState) -> bool {
    let mut password = ui.get_password().to_string();
    let typed_password = !password.is_empty();
    let https = ui.get_https();
    let port = ui.get_port().parse::<u16>().unwrap_or(0);
    let editing = ui.get_location_id().parse::<u64>().ok();
    let previous = editing.and_then(|id| {
        app.network_locations
            .iter()
            .find(|location| location.id == id)
            .and_then(|location| match &location.target {
                NetworkTarget::WebDav(connection) => Some(connection.clone()),
                _ => None,
            })
    });
    let revision = previous
        .as_ref()
        .map(|connection| connection.revision)
        .unwrap_or(1);
    let endpoint = match webdav::validate_endpoint(
        ui.get_name().as_str(),
        https,
        ui.get_host().as_str(),
        port,
        ui.get_root().as_str(),
        ui.get_username().as_str(),
        revision,
    ) {
        Ok(endpoint) => endpoint,
        Err(_) => {
            ui.set_error_text(match app.language {
                Language::Chinese => "请检查名称、主机、端口、根路径和用户名".into(),
                Language::English => "Check the name, host, port, root path, and username".into(),
            });
            return false;
        }
    };
    if password.is_empty()
        && let Some(previous) = previous.as_ref()
        && let Ok(Some(existing)) =
            crate::platform::windows::webdav_credentials::load(previous.connection_id)
    {
        password = existing;
    }
    if password.is_empty() && previous.is_none() {
        ui.set_error_text(match app.language {
            Language::Chinese => "新建位置需要密码".into(),
            Language::English => "A new location needs a password".into(),
        });
        return false;
    }
    let endpoint_changed = previous.as_ref().is_some_and(|connection| {
        connection.connection_id != endpoint.connection_id
            || connection.https != endpoint.https
            || connection.host != endpoint.host
            || connection.port != endpoint.port
            || connection.root != endpoint.root.canonical()
            || connection.username != endpoint.username
    });
    let revision = if previous.is_none() {
        1
    } else if endpoint_changed || typed_password {
        previous
            .as_ref()
            .map(|connection| connection.revision.saturating_add(1))
            .unwrap_or(1)
    } else {
        previous
            .as_ref()
            .map(|connection| connection.revision)
            .unwrap_or(1)
    };
    if password.is_empty() && endpoint_changed {
        ui.set_error_text(match app.language {
            Language::Chinese => "更改服务器或用户名时需要重新输入密码".into(),
            Language::English => {
                "Enter the password again when the server or username changes".into()
            }
        });
        return false;
    }
    if (typed_password || endpoint_changed)
        && !password.is_empty()
        && crate::platform::windows::webdav_credentials::store(
            endpoint.connection_id,
            &endpoint.username,
            &password,
        )
        .is_err()
    {
        ui.set_error_text(match app.language {
            Language::Chinese => "密码没有写入 Windows 凭据".into(),
            Language::English => "The password could not be stored in Windows credentials".into(),
        });
        return false;
    }
    let connection = WebDavConnection {
        connection_id: endpoint.connection_id,
        revision,
        https: endpoint.https,
        host: endpoint.host,
        port: endpoint.port,
        root: endpoint.root.canonical(),
        username: endpoint.username,
    };
    let mut catalog = NetworkLocationCatalog::new(app.network_locations.clone());
    let saved = if let Some(id) = editing {
        catalog.update_webdav(id, endpoint.display_name, connection)
    } else {
        catalog
            .add_webdav(endpoint.display_name, connection)
            .map(|_| ())
    };
    if let Err(error) = saved {
        ui.set_error_text(format!("{error:?}").into());
        return false;
    }
    if let Some(previous) = previous
        .as_ref()
        .filter(|connection| connection.connection_id != endpoint.connection_id)
    {
        let _ = crate::platform::windows::webdav_credentials::delete(previous.connection_id);
    }
    app.network_locations = catalog.locations().to_vec();
    app.network_location_generation = app.network_location_generation.wrapping_add(1).max(1);
    let connection_id = endpoint.connection_id;
    for window in app.windows.values_mut() {
        for tab in window.tabs.values_mut() {
            let matches_connection = [tab.visible_location(), tab.requested_location().as_ref()]
                .into_iter()
                .flatten()
                .filter_map(NavigationLocation::webdav_place)
                .any(|place| place.connection_id == connection_id);
            if matches_connection {
                tab.cancel_pending();
            }
        }
    }
    ui.set_password("".into());
    true
}

pub(super) struct RemoteDragFile {
    pub name: String,
    pub size: Option<u64>,
    pub open:
        std::sync::Arc<dyn Fn() -> std::io::Result<Box<dyn std::io::Read + Send>> + Send + Sync>,
}

pub(super) fn prepare_remote_drag(
    app: &AppState,
    entries: &[(String, Option<u64>, WebDavEntry)],
) -> Option<Vec<RemoteDragFile>> {
    let first = entries.first()?;
    let (endpoint, password) = stored_endpoint(app, first.2.connection_id)?;
    let mut prepared = Vec::new();
    for (name, size, identity) in entries {
        if identity.connection_id != endpoint.connection_id {
            continue;
        }
        if name_validation::validate_name(std::ffi::OsStr::new(name)).is_err() {
            continue;
        }
        let Ok(source) = ResourcePath::parse_root(&identity.path) else {
            continue;
        };
        let endpoint = endpoint.clone();
        let password = password.clone();
        prepared.push(RemoteDragFile {
            name: name.clone(),
            size: *size,
            open: std::sync::Arc::new(move || open_remote_reader(&endpoint, &password, &source)),
        });
    }
    (!prepared.is_empty()).then_some(prepared)
}

fn open_remote_reader(
    endpoint: &webdav::Endpoint,
    password: &str,
    source: &webdav::ResourcePath,
) -> std::io::Result<Box<dyn std::io::Read + Send>> {
    let cancel = Arc::new(AtomicBool::new(false));
    let slot = transfer_slots()
        .acquire(endpoint.connection_id, &cancel)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelled"))?;
    let body = webdav::open_file_body(endpoint, password, source, &cancel)
        .map_err(|error| std::io::Error::other(error.code()))?;
    Ok(Box::new(SlotReader { body, _slot: slot }))
}

struct SlotReader {
    body: Box<dyn std::io::Read + Send>,
    _slot: webdav::SlotGuard,
}

impl std::io::Read for SlotReader {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        self.body.read(output)
    }
}

pub(super) fn stored_endpoint(app: &AppState, connection_id: u64) -> Option<(Endpoint, String)> {
    let connection = app
        .network_locations
        .iter()
        .find_map(|location| match &location.target {
            NetworkTarget::WebDav(connection) if connection.connection_id == connection_id => {
                Some(connection.clone())
            }
            _ => None,
        })?;
    let root = ResourcePath::parse_root(&connection.root).ok()?;
    let password = crate::platform::windows::webdav_credentials::load(connection.connection_id)
        .ok()
        .flatten()?;
    if password.is_empty() {
        return None;
    }
    Some((
        Endpoint {
            connection_id: connection.connection_id,
            revision: connection.revision,
            https: connection.https,
            host: connection.host,
            port: connection.port,
            root,
            username: connection.username,
            display_name: String::new(),
        },
        password,
    ))
}

fn endpoint_for_connection(
    app: &AppState,
    connection_id: u64,
    fallback_title: String,
) -> Option<(Endpoint, String, Language)> {
    let language = app.language;
    let Some((endpoint, password)) = stored_endpoint(app, connection_id) else {
        push_failed_job(
            RemoteJobKind::Download,
            fallback_title,
            failure_text(language, &Failure::Unauthorized),
        );
        return None;
    };
    Some((endpoint, password, language))
}

pub(super) fn start_download(
    state: SharedSessions,
    entries: Vec<crate::domain::FileEntry>,
    open_after: bool,
) {
    let (endpoint, password, parent, language) = {
        let app = state.lock().expect("app state mutex is not poisoned");
        let Some(first) = entries.first().and_then(|entry| entry.webdav.as_ref()) else {
            return;
        };
        let Some((endpoint, password, language)) =
            endpoint_for_connection(&app, first.connection_id, first.path.clone())
        else {
            return;
        };
        let Ok(parent) = crate::platform::windows::network::downloads_directory() else {
            return;
        };
        (endpoint, password, parent, language)
    };
    for entry in entries {
        let Some(identity) = entry.webdav.clone() else {
            continue;
        };
        let Ok(source) = ResourcePath::parse_root(&identity.path) else {
            continue;
        };
        let endpoint = endpoint.clone();
        let password = password.clone();
        let parent = parent.clone();
        let name = entry.display_name.clone();
        let directory = entry.kind == EntryKind::Directory;
        let (id, cancel) = push_job(
            RemoteJobKind::Download,
            name.clone(),
            parent.display().to_string(),
            entry.size_bytes.filter(|_| !directory),
            language,
        );
        thread::spawn(move || {
            let Some(_slot) = transfer_slots().acquire(endpoint.connection_id, &cancel) else {
                finish_download(id, Err(Failure::Cancelled), false, language);
                return;
            };
            let result = if directory {
                webdav::download_tree(
                    &endpoint,
                    &password,
                    &source,
                    &parent,
                    &cancel,
                    &mut |progress| {
                        update_job_progress(id, progress.bytes, None, &progress.current)
                    },
                )
                .map(|finish| finish.path)
            } else {
                let destination = parent.join(&name);
                webdav::download_file(
                    &endpoint,
                    &password,
                    &source,
                    &destination,
                    &cancel,
                    &mut |bytes, total| update_job_progress(id, bytes, total, &name),
                )
                .map(|finish| finish.path)
            };
            finish_download(id, result, open_after, language);
        });
    }
}

fn finish_download(
    id: u64,
    result: Result<PathBuf, Failure>,
    open_after: bool,
    language: Language,
) {
    let path = result.as_ref().ok().cloned();
    finish_job(id, RemoteJobKind::Download, result.map(|_| ()), language);
    if open_after && let Some(path) = path {
        let _ = crate::platform::open_path(&path);
    }
}

pub(super) fn start_create_folder(
    state: SharedSessions,
    directory_sender: mpsc::Sender<DirectoryRequest>,
    origin_tab: TabId,
    place: WebDavPlace,
) {
    let (endpoint, password, language, parent, base_name, window_id) = {
        let app = state.lock().expect("app state mutex is not poisoned");
        let Some((endpoint, password, language)) =
            endpoint_for_connection(&app, place.connection_id, place.path.clone())
        else {
            return;
        };
        let Ok(parent) = ResourcePath::parse_root(&place.path) else {
            return;
        };
        let base_name = match language {
            Language::Chinese => "新建文件夹",
            Language::English => "New folder",
        }
        .to_owned();
        let window_id = app.window_for_tab(origin_tab);
        (endpoint, password, language, parent, base_name, window_id)
    };
    let (id, cancel) = push_job(
        RemoteJobKind::CreateFolder,
        base_name.clone(),
        place.path.clone(),
        None,
        language,
    );
    thread::spawn(move || {
        let result =
            webdav::create_unique_directory(&endpoint, &password, &parent, &base_name, &cancel);
        let created = result.as_ref().ok().map(ResourcePath::canonical);
        finish_job(
            id,
            RemoteJobKind::CreateFolder,
            result.map(|_| ()),
            language,
        );
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(created_path) = created {
                if let (Some(window_id), Ok(mut app)) = (window_id, state.lock()) {
                    let is_current = app
                        .window(window_id)
                        .is_some_and(|window| window.active_tab == origin_tab)
                        && app.tab(origin_tab).is_some_and(|tab| {
                            tab.visible_location()
                                .and_then(NavigationLocation::webdav_place)
                                .is_some_and(|current| {
                                    current.connection_id == place.connection_id
                                        && current.path == place.path
                                })
                        });
                    if is_current {
                        app.webdav_focus_after_refresh.insert(
                            origin_tab,
                            PendingWebDavFocus {
                                connection_id: place.connection_id,
                                directory: place.path.clone(),
                                paths: vec![created_path],
                                action: PendingFocusAction::Rename { window_id },
                            },
                        );
                    }
                }
                refresh_webdav_directories(
                    &state,
                    &directory_sender,
                    place.connection_id,
                    &[place.path],
                );
            }
            refresh_operation_badges(&state);
        });
    });
}

pub(super) fn start_rename(
    state: SharedSessions,
    directory_sender: mpsc::Sender<DirectoryRequest>,
    identity: WebDavEntry,
    is_directory: bool,
    new_name: &str,
) -> Result<OperationId, String> {
    let new_name = new_name.to_owned();
    let (endpoint, password, language, source, destination) = {
        let app = state.lock().expect("app state mutex is not poisoned");
        name_validation::validate_name(std::ffi::OsStr::new(&new_name))
            .map_err(|error| Texts::new(app.language).rename_validation(error))?;
        let Some((endpoint, password)) = stored_endpoint(&app, identity.connection_id) else {
            return Err(failure_text(app.language, &Failure::Unauthorized));
        };
        let source = ResourcePath::parse_root(&identity.path)
            .map_err(|_| failure_text(app.language, &Failure::Protocol("invalid_path")))?;
        let parent = source
            .parent()
            .ok_or_else(|| failure_text(app.language, &Failure::Protocol("outside_root")))?;
        let destination = parent
            .join_child(&new_name)
            .map_err(|_| failure_text(app.language, &Failure::InvalidName))?;
        (endpoint, password, app.language, source, destination)
    };
    let (id, cancel) = push_job(
        RemoteJobKind::Rename,
        source.name().unwrap_or(&new_name).to_owned(),
        destination.canonical(),
        None,
        language,
    );
    thread::spawn(move || {
        let result = webdav::move_entry(
            &endpoint,
            &password,
            &source,
            &destination,
            is_directory,
            false,
            &cancel,
        );
        let error_text = result
            .as_ref()
            .err()
            .map(|error| failure_text(language, error));
        finish_job(id, RemoteJobKind::Rename, result, language);
        let source_canonical = source.canonical();
        let dest_canonical = destination.canonical();
        let connection_id = endpoint.connection_id;
        let _ = slint::invoke_from_event_loop(move || {
            let op_id = OperationId(id);
            if let Some(message) = error_text {
                if let Some((submission, _)) =
                    rename_submission::finish_with_error(&state, op_id, Some(message.clone()))
                    && let Some(ui) = window_ui(submission.window_id())
                {
                    rename_submission::present_completion(&ui, &state, submission, Some(message));
                }
            } else {
                let _ = rename_submission::finish_with_error(&state, op_id, None);
                apply_completed_webdav_rename(
                    &state,
                    &directory_sender,
                    connection_id,
                    &source_canonical,
                    &new_name,
                    &dest_canonical,
                );
            }
            refresh_operation_badges(&state);
        });
    });
    Ok(OperationId(id))
}

fn apply_completed_webdav_rename(
    state: &SharedSessions,
    directory_sender: &mpsc::Sender<DirectoryRequest>,
    connection_id: u64,
    old_path: &str,
    new_name: &str,
    new_path: &str,
) {
    let (updated_tabs, reload_tabs) = {
        let mut app = state.lock().expect("app state mutex is not poisoned");
        let old_prefix = format!("{}/", old_path.trim_end_matches('/'));
        let mut updated_tabs = Vec::new();
        let mut reload_tabs = Vec::new();
        let targets =
            app.windows
                .values()
                .flat_map(|window| window.tabs.values())
                .filter_map(|tab| {
                    let place = tab.visible_location()?.webdav_place()?.clone();
                    if place.connection_id != connection_id {
                        return None;
                    }
                    if place.path == old_path || place.path.starts_with(&old_prefix) {
                        let suffix = place.path.strip_prefix(old_path).unwrap_or("");
                        let next = WebDavPlace {
                            path: format!("{new_path}{suffix}"),
                            ..place
                        };
                        return Some((tab.id, Some(next)));
                    }
                    let parent = ResourcePath::parse_root(old_path)
                        .ok()
                        .and_then(|p| p.parent())
                        .map(|p| p.canonical());
                    let same_parent = parent.as_deref() == Some(place.path.as_str());
                    let contains_entry = tab.load_state == crate::domain::LoadState::Complete
                        && tab.visible_entries().iter().any(|entry| {
                            entry.webdav.as_ref().is_some_and(|w| {
                                w.connection_id == connection_id && w.path == old_path
                            })
                        });
                    (same_parent || contains_entry).then_some((tab.id, None))
                })
                .collect::<Vec<_>>();
        for (tab_id, rebased) in targets {
            if let Some(next_place) = rebased {
                reload_tabs.push((tab_id, next_place));
                continue;
            }
            let Some(tab) = app.tab_mut(tab_id) else {
                continue;
            };
            if tab
                .rename_loaded_webdav_entry(connection_id, old_path, new_name, new_path)
                .is_some()
            {
                updated_tabs.push(tab_id);
            } else if let Some(place) = tab
                .visible_location()
                .and_then(NavigationLocation::webdav_place)
                .cloned()
            {
                reload_tabs.push((tab_id, place));
            }
        }
        if let Some(clipboard) = app.webdav_clipboard.as_mut()
            && clipboard.connection_id == connection_id
        {
            for item in &mut clipboard.items {
                if item.path == old_path {
                    item.path = new_path.to_owned();
                    item.name = new_name.to_owned();
                }
            }
        }
        (updated_tabs, reload_tabs)
    };
    for tab_id in updated_tabs {
        super::refresh_tab_window(state, tab_id);
    }
    for (tab_id, place) in reload_tabs {
        let _ = submit_webdav_navigation(
            directory_sender,
            state,
            tab_id,
            place,
            NavigationKind::Refresh,
        );
    }
}

pub(super) fn start_upload_paths(
    state: SharedSessions,
    directory_sender: mpsc::Sender<DirectoryRequest>,
    origin_tab: TabId,
    place: WebDavPlace,
    local_paths: Vec<PathBuf>,
    staging_root: Option<PathBuf>,
) {
    if local_paths.is_empty() {
        platform::windows::drag_drop::discard_drop_staging(staging_root);
        return;
    }
    let (endpoint, password, language, dest_dir) = {
        let app = state.lock().expect("app state mutex is not poisoned");
        let Some((endpoint, password, language)) =
            endpoint_for_connection(&app, place.connection_id, place.path.clone())
        else {
            drop(app);
            platform::windows::drag_drop::discard_drop_staging(staging_root);
            return;
        };
        let Ok(dest_dir) = ResourcePath::parse_root(&place.path) else {
            drop(app);
            platform::windows::drag_drop::discard_drop_staging(staging_root);
            return;
        };
        (endpoint, password, language, dest_dir)
    };
    let title = if local_paths.len() == 1 {
        local_paths[0]
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Upload")
            .to_owned()
    } else {
        match language {
            Language::Chinese => format!("{} 个项目", local_paths.len()),
            Language::English => format!("{} items", local_paths.len()),
        }
    };
    let (id, cancel) = push_job(
        RemoteJobKind::Upload,
        title,
        place.path.clone(),
        None,
        language,
    );
    thread::spawn(move || {
        let Some(_slot) = transfer_slots().acquire(endpoint.connection_id, &cancel) else {
            platform::windows::drag_drop::discard_drop_staging(staging_root);
            finish_job(id, RemoteJobKind::Upload, Err(Failure::Cancelled), language);
            return;
        };
        let total_known = {
            let mut sum = 0_u64;
            let mut all_files = true;
            for path in &local_paths {
                if let Ok(meta) = std::fs::symlink_metadata(path)
                    && meta.is_file()
                {
                    sum = sum.saturating_add(meta.len());
                } else {
                    all_files = false;
                    break;
                }
            }
            all_files.then_some(sum)
        };
        if let Some(total) = total_known {
            update_job_progress(id, 0, Some(total), "");
        }
        let mut defaults = HashMap::new();
        let mut uploaded_targets = Vec::new();
        let mut completed_bytes = 0_u64;
        let mut outcome: Result<(), Failure> = Ok(());
        for local_path in &local_paths {
            if cancel.load(Ordering::Acquire) {
                outcome = Err(Failure::Cancelled);
                break;
            }
            let Ok(meta) = std::fs::symlink_metadata(local_path) else {
                outcome = Err(Failure::NotFound);
                break;
            };
            let Some(name) = local_path.file_name().and_then(|n| n.to_str()) else {
                outcome = Err(Failure::InvalidName);
                break;
            };
            if name_validation::validate_name(std::ffi::OsStr::new(name)).is_err() {
                outcome = Err(Failure::InvalidName);
                break;
            }
            if meta.is_dir() {
                let before = completed_bytes;
                let res = webdav::upload_tree(
                    &endpoint,
                    &password,
                    local_path,
                    &dest_dir,
                    &cancel,
                    &mut |src, dst, is_dir| {
                        ask_remote_conflict(
                            id,
                            &cancel,
                            &mut defaults,
                            is_dir,
                            src.display().to_string(),
                            dst.canonical(),
                        )
                    },
                    &mut |_| {},
                    &mut |progress| {
                        update_job_progress(
                            id,
                            before.saturating_add(progress.bytes),
                            total_known,
                            &progress.current,
                        );
                    },
                );
                match res {
                    Ok(finish) => {
                        completed_bytes = before.saturating_add(finish.bytes);
                        uploaded_targets.push(finish.path.canonical());
                    }
                    Err(err) => {
                        outcome = Err(err);
                        break;
                    }
                }
            } else if meta.is_file() {
                let Ok(dest) = dest_dir.join_child(name) else {
                    outcome = Err(Failure::InvalidName);
                    break;
                };
                let before = completed_bytes;
                let res = webdav::upload_single_with_conflict(
                    &endpoint,
                    &password,
                    local_path,
                    &dest,
                    &cancel,
                    &mut |src, dst, is_dir| {
                        ask_remote_conflict(
                            id,
                            &cancel,
                            &mut defaults,
                            is_dir,
                            src.display().to_string(),
                            dst.canonical(),
                        )
                    },
                    &mut |_| {},
                    &mut |sent, _| {
                        update_job_progress(id, before.saturating_add(sent), total_known, name);
                    },
                );
                match res {
                    Ok(Some(finish)) => {
                        completed_bytes = before.saturating_add(finish.bytes);
                        uploaded_targets.push(finish.path.canonical());
                    }
                    Ok(None) => {}
                    Err(err) => {
                        outcome = Err(err);
                        break;
                    }
                }
            }
        }
        platform::windows::drag_drop::discard_drop_staging(staging_root);
        finish_job(id, RemoteJobKind::Upload, outcome, language);
        let _ = slint::invoke_from_event_loop(move || {
            if !uploaded_targets.is_empty() {
                if let Ok(mut app) = state.lock() {
                    app.webdav_focus_after_refresh.insert(
                        origin_tab,
                        PendingWebDavFocus {
                            connection_id: place.connection_id,
                            directory: place.path.clone(),
                            paths: uploaded_targets,
                            action: PendingFocusAction::Select,
                        },
                    );
                }
                refresh_webdav_directories(
                    &state,
                    &directory_sender,
                    place.connection_id,
                    &[place.path],
                );
            }
            refresh_operation_badges(&state);
        });
    });
}

#[derive(Debug, Clone)]
pub(super) struct RemoteSourceSpec {
    pub path: String,
    pub name: String,
    pub is_directory: bool,
}

pub(super) fn start_copy_or_move(
    state: SharedSessions,
    directory_sender: mpsc::Sender<DirectoryRequest>,
    origin_tab: TabId,
    destination: WebDavPlace,
    sources: Vec<RemoteSourceSpec>,
    is_move: bool,
) {
    if sources.is_empty() {
        return;
    }
    let kind = if is_move {
        RemoteJobKind::Move
    } else {
        RemoteJobKind::Copy
    };
    let (endpoint, password, language, dest_dir) = {
        let app = state.lock().expect("app state mutex is not poisoned");
        let Some((endpoint, password, language)) =
            endpoint_for_connection(&app, destination.connection_id, destination.path.clone())
        else {
            return;
        };
        let Ok(dest_dir) = ResourcePath::parse_root(&destination.path) else {
            return;
        };
        (endpoint, password, language, dest_dir)
    };
    let title = if sources.len() == 1 {
        sources[0].name.clone()
    } else {
        match language {
            Language::Chinese => format!("{} 个项目", sources.len()),
            Language::English => format!("{} items", sources.len()),
        }
    };
    let (id, cancel) = push_job(kind, title, destination.path.clone(), None, language);
    thread::spawn(move || {
        let Some(_slot) = transfer_slots().acquire(endpoint.connection_id, &cancel) else {
            finish_job(id, kind, Err(Failure::Cancelled), language);
            return;
        };
        let mut defaults = HashMap::new();
        let mut affected_dirs = HashSet::new();
        let mut completed_targets = Vec::new();
        let mut outcome: Result<(), Failure> = Ok(());
        for source in &sources {
            if cancel.load(Ordering::Acquire) {
                outcome = Err(Failure::Cancelled);
                break;
            }
            let Ok(src_path) = ResourcePath::parse_root(&source.path) else {
                outcome = Err(Failure::Protocol("invalid_path"));
                break;
            };
            let Ok(dst_path) = dest_dir.join_child(&source.name) else {
                outcome = Err(Failure::InvalidName);
                break;
            };
            update_job_progress(id, 0, None, &source.name);
            let run = |target: &ResourcePath, overwrite: bool| {
                if is_move {
                    webdav::move_entry(
                        &endpoint,
                        &password,
                        &src_path,
                        target,
                        source.is_directory,
                        overwrite,
                        &cancel,
                    )
                } else {
                    webdav::copy_entry(
                        &endpoint,
                        &password,
                        &src_path,
                        target,
                        source.is_directory,
                        overwrite,
                        &cancel,
                    )
                }
            };
            let step = match run(&dst_path, false) {
                Ok(()) => Ok(Some(dst_path.canonical())),
                Err(Failure::Conflict) => {
                    match ask_remote_conflict(
                        id,
                        &cancel,
                        &mut defaults,
                        source.is_directory,
                        src_path.canonical(),
                        dst_path.canonical(),
                    ) {
                        ConflictAction::Skip => Ok(None),
                        ConflictAction::Replace => {
                            run(&dst_path, true).map(|()| Some(dst_path.canonical()))
                        }
                        ConflictAction::KeepBoth => {
                            match webdav::find_keep_both_remote(
                                &endpoint,
                                &password,
                                &dst_path,
                                source.is_directory,
                                &cancel,
                            ) {
                                Ok(unique) => {
                                    run(&unique, false).map(|()| Some(unique.canonical()))
                                }
                                Err(err) => Err(err),
                            }
                        }
                    }
                }
                Err(err) => Err(err),
            };
            match step {
                Ok(Some(final_target)) => {
                    completed_targets.push(final_target);
                    affected_dirs.insert(dest_dir.canonical());
                    if is_move && let Some(parent) = src_path.parent() {
                        affected_dirs.insert(parent.canonical());
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    outcome = Err(err);
                    break;
                }
            }
        }
        let moved_ok = is_move && outcome.is_ok();
        finish_job(id, kind, outcome, language);
        let affected_vec = affected_dirs.into_iter().collect::<Vec<_>>();
        let _ = slint::invoke_from_event_loop(move || {
            if moved_ok
                && let Ok(mut app) = state.lock()
                && app
                    .webdav_clipboard
                    .as_ref()
                    .is_some_and(|cb| cb.cut && cb.connection_id == destination.connection_id)
            {
                app.webdav_clipboard = None;
            }
            if !completed_targets.is_empty()
                && let Ok(mut app) = state.lock()
            {
                app.webdav_focus_after_refresh.insert(
                    origin_tab,
                    PendingWebDavFocus {
                        connection_id: destination.connection_id,
                        directory: destination.path.clone(),
                        paths: completed_targets,
                        action: PendingFocusAction::Select,
                    },
                );
            }
            if !affected_vec.is_empty() {
                refresh_webdav_directories(
                    &state,
                    &directory_sender,
                    destination.connection_id,
                    &affected_vec,
                );
            }
            refresh_operation_badges(&state);
        });
    });
}

pub(super) fn start_delete(
    state: SharedSessions,
    directory_sender: mpsc::Sender<DirectoryRequest>,
    place: WebDavPlace,
    entries: Vec<crate::domain::FileEntry>,
) {
    if entries.is_empty() {
        return;
    }
    let (endpoint, password, language) = {
        let app = state.lock().expect("app state mutex is not poisoned");
        let Some((endpoint, password, language)) =
            endpoint_for_connection(&app, place.connection_id, place.path.clone())
        else {
            return;
        };
        (endpoint, password, language)
    };
    let title = if entries.len() == 1 {
        entries[0].display_name.clone()
    } else {
        match language {
            Language::Chinese => format!("{} 个项目", entries.len()),
            Language::English => format!("{} items", entries.len()),
        }
    };
    let (id, cancel) = push_job(
        RemoteJobKind::Delete,
        title,
        place.path.clone(),
        None,
        language,
    );
    thread::spawn(move || {
        let Some(_slot) = transfer_slots().acquire(endpoint.connection_id, &cancel) else {
            finish_job(id, RemoteJobKind::Delete, Err(Failure::Cancelled), language);
            return;
        };
        let mut affected_dirs = HashSet::new();
        let mut deleted_dirs = Vec::new();
        let mut outcome: Result<(), Failure> = Ok(());
        for entry in &entries {
            if cancel.load(Ordering::Acquire) {
                outcome = Err(Failure::Cancelled);
                break;
            }
            let Some(identity) = entry.webdav.as_ref() else {
                continue;
            };
            let Ok(target) = ResourcePath::parse_root(&identity.path) else {
                outcome = Err(Failure::Protocol("invalid_path"));
                break;
            };
            let is_dir = entry.kind == EntryKind::Directory;
            update_job_progress(id, 0, None, &entry.display_name);
            match webdav::delete_entry(&endpoint, &password, &target, is_dir, &cancel) {
                Ok(()) => {
                    if let Some(parent) = target.parent() {
                        affected_dirs.insert(parent.canonical());
                    }
                    if is_dir {
                        deleted_dirs.push(target.canonical());
                    }
                }
                Err(err) => {
                    outcome = Err(err);
                    break;
                }
            }
        }
        finish_job(id, RemoteJobKind::Delete, outcome, language);
        let affected_vec = affected_dirs.into_iter().collect::<Vec<_>>();
        let _ = slint::invoke_from_event_loop(move || {
            if !affected_vec.is_empty() || !deleted_dirs.is_empty() {
                let mut all_affected = affected_vec;
                all_affected.extend(deleted_dirs);
                refresh_webdav_directories(
                    &state,
                    &directory_sender,
                    place.connection_id,
                    &all_affected,
                );
            }
            refresh_operation_badges(&state);
        });
    });
}

pub(super) fn refresh_webdav_directories(
    state: &SharedSessions,
    directory_sender: &mpsc::Sender<DirectoryRequest>,
    connection_id: u64,
    directories: &[String],
) {
    let targets = {
        let app = state.lock().expect("app state mutex is not poisoned");
        app.windows
            .values()
            .flat_map(|window| window.tabs.values())
            .filter_map(|tab| {
                let place = tab.visible_location()?.webdav_place()?.clone();
                if place.connection_id != connection_id {
                    return None;
                }
                let matches = directories.iter().any(|dir| {
                    place.path == *dir
                        || place
                            .path
                            .starts_with(&format!("{}/", dir.trim_end_matches('/')))
                });
                matches.then_some((tab.id, place))
            })
            .collect::<Vec<_>>()
    };
    for (tab_id, place) in targets {
        let _ = submit_webdav_navigation(
            directory_sender,
            state,
            tab_id,
            place,
            NavigationKind::BackgroundRefresh,
        );
    }
    refresh_all_windows(state, RefreshRegions::CONTENT | RefreshRegions::STATUS);
}

fn transfer_slots() -> Arc<webdav::SlotPool> {
    static SLOTS: std::sync::OnceLock<Arc<webdav::SlotPool>> = std::sync::OnceLock::new();
    SLOTS.get_or_init(webdav::SlotPool::new).clone()
}

pub(super) fn listing_error_text(language: Language, message: &str) -> String {
    let Some(code) = message.strip_prefix("webdav:") else {
        return message.to_owned();
    };
    let failure = match code {
        "unauthorized" => Failure::Unauthorized,
        "forbidden" => Failure::Forbidden,
        "not_found" => Failure::NotFound,
        "too_many_requests" => Failure::TooManyRequests,
        "locked" => Failure::Locked,
        "certificate" => Failure::Certificate,
        "expired_link" => Failure::ExpiredLink,
        "network" => Failure::Network,
        "timed_out" => Failure::TimedOut,
        "invalid_xml" => Failure::InvalidXml,
        "conflict" => Failure::Conflict,
        "invalid_name" => Failure::InvalidName,
        "insufficient_space" => Failure::InsufficientSpace,
        "unsupported_copy" => Failure::UnsupportedCopy,
        "unsupported_temp_upload" => Failure::UnsupportedTempUpload,
        "self_containment" => Failure::SelfContainment,
        "invalid_root" | "invalid_path" => Failure::Protocol("invalid_path"),
        other if other.starts_with("server:") => {
            return match language {
                Language::Chinese => "服务器拒绝了这次浏览".to_owned(),
                Language::English => "The server rejected this listing".to_owned(),
            };
        }
        other if other.starts_with("redirect:") => {
            Failure::Redirect(webdav::RedirectReject::CrossOrigin)
        }
        _ => Failure::Network,
    };
    failure_text(language, &failure)
}

pub(super) fn failure_text(language: Language, failure: &Failure) -> String {
    match (language, failure) {
        (Language::Chinese, Failure::Cancelled) => "已取消".to_owned(),
        (Language::Chinese, Failure::Unauthorized) => "登录被拒绝".to_owned(),
        (Language::Chinese, Failure::Forbidden) => "没有访问权限".to_owned(),
        (Language::Chinese, Failure::NotFound) => "找不到这个位置".to_owned(),
        (Language::Chinese, Failure::TooManyRequests) => "请求过于频繁".to_owned(),
        (Language::Chinese, Failure::Locked) => "远端项目已被锁定".to_owned(),
        (Language::Chinese, Failure::Certificate) => "证书校验失败".to_owned(),
        (Language::Chinese, Failure::ExpiredLink) => "直链已失效".to_owned(),
        (Language::Chinese, Failure::Conflict) => "目标位置已有同名项目，未覆盖".to_owned(),
        (Language::Chinese, Failure::InvalidName) => "名称不能用作 Windows 文件名".to_owned(),
        (Language::Chinese, Failure::InsufficientSpace) => "目标存储空间不足".to_owned(),
        (Language::Chinese, Failure::UnsupportedCopy) => {
            "服务器不支持 WebDAV 复制（COPY）".to_owned()
        }
        (Language::Chinese, Failure::UnsupportedTempUpload) => {
            "服务器不支持临时上传或 MOVE 提交，已停止以免覆盖现有文件".to_owned()
        }
        (Language::Chinese, Failure::SelfContainment) => {
            "不能将文件夹移动或复制到其自身或子目录中".to_owned()
        }
        (Language::Chinese, Failure::TempLeftover { reason, temp_path }) => format!(
            "{}；远端临时文件可能仍残留，请手动处理：{}",
            failure_text(language, reason),
            temp_path
        ),
        (Language::Chinese, Failure::Redirect(_)) => "重定向被拒绝".to_owned(),
        (Language::Chinese, Failure::Network) => "网络连接中断".to_owned(),
        (Language::Chinese, Failure::TimedOut) => "等待响应超时".to_owned(),
        (Language::Chinese, Failure::InvalidXml) => "目录数据无法读取".to_owned(),
        (Language::Chinese, Failure::Server(_)) => "服务器拒绝了这次请求".to_owned(),
        (Language::Chinese, Failure::Incomplete(_)) => "目录没有完整加载".to_owned(),
        (Language::Chinese, Failure::Protocol(_)) => "连接设置或路径无效".to_owned(),
        (Language::English, Failure::Cancelled) => "Cancelled".to_owned(),
        (Language::English, Failure::Unauthorized) => "Sign-in was rejected".to_owned(),
        (Language::English, Failure::Forbidden) => "Access was denied".to_owned(),
        (Language::English, Failure::NotFound) => "The location was not found".to_owned(),
        (Language::English, Failure::TooManyRequests) => "Too many requests".to_owned(),
        (Language::English, Failure::Locked) => "The remote item is locked".to_owned(),
        (Language::English, Failure::Certificate) => "The certificate was rejected".to_owned(),
        (Language::English, Failure::ExpiredLink) => "The direct link has expired".to_owned(),
        (Language::English, Failure::Conflict) => {
            "An item with this name already exists and was not overwritten".to_owned()
        }
        (Language::English, Failure::InvalidName) => {
            "The name is not a valid Windows file name".to_owned()
        }
        (Language::English, Failure::InsufficientSpace) => "Not enough storage space".to_owned(),
        (Language::English, Failure::UnsupportedCopy) => {
            "The server does not support WebDAV COPY".to_owned()
        }
        (Language::English, Failure::UnsupportedTempUpload) => {
            "The server rejected temporary upload or MOVE commit; aborted to protect existing files"
                .to_owned()
        }
        (Language::English, Failure::SelfContainment) => {
            "Cannot move or copy a folder into itself or a subfolder".to_owned()
        }
        (Language::English, Failure::TempLeftover { reason, temp_path }) => format!(
            "{}; a temporary remote file may remain: {}",
            failure_text(language, reason),
            temp_path
        ),
        (Language::English, Failure::Redirect(_)) => "The redirect was rejected".to_owned(),
        (Language::English, Failure::Network) => "The network connection failed".to_owned(),
        (Language::English, Failure::TimedOut) => "The server stopped responding".to_owned(),
        (Language::English, Failure::InvalidXml) => {
            "The directory data could not be read".to_owned()
        }
        (Language::English, Failure::Server(_)) => "The server rejected this request".to_owned(),
        (Language::English, Failure::Incomplete(_)) => {
            "The directory listing is incomplete".to_owned()
        }
        (Language::English, Failure::Protocol(_)) => {
            "The connection settings or path are invalid".to_owned()
        }
    }
}

pub(super) fn open_entry(
    state: &SharedSessions,
    sender: &std::sync::mpsc::Sender<DirectoryRequest>,
    tab_id: TabId,
    entry: &crate::domain::FileEntry,
) {
    if let Some(identity) = entry.webdav.clone() {
        if entry.kind == EntryKind::Directory {
            submit_webdav_navigation(
                sender,
                state,
                tab_id,
                WebDavPlace {
                    connection_id: identity.connection_id,
                    revision: identity.revision,
                    root: identity.root,
                    path: identity.path,
                },
                NavigationKind::Normal,
            );
        } else {
            start_download(state.clone(), vec![entry.clone()], true);
        }
    }
}

pub(super) fn selected_remote_entries(app: &AppState) -> Option<Vec<crate::domain::FileEntry>> {
    let tab = app.active();
    let entries = tab
        .selected
        .iter()
        .filter_map(|id| tab.visible_entry(*id).cloned())
        .filter(|entry| entry.webdav.is_some())
        .collect::<Vec<_>>();
    (!entries.is_empty()).then_some(entries)
}

pub(super) fn clipboard_items_from_selection(app: &AppState) -> Vec<WebDavClipboardItem> {
    selected_remote_entries(app)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| {
            let webdav = entry.webdav?;
            Some(WebDavClipboardItem {
                path: webdav.path,
                name: entry.original_name.to_string_lossy().into_owned(),
                is_directory: entry.kind == EntryKind::Directory,
            })
        })
        .collect()
}

pub(super) fn remote_drag_payload_for_entries(
    entries: &[super::DraggedEntry],
) -> Option<platform::windows::drag_drop::RemoteDragPayload> {
    let mut connection_id = None;
    let mut revision = 0;
    let mut items = Vec::new();
    for entry in entries {
        let super::DraggedEntry::Remote {
            identity,
            name,
            is_directory,
            ..
        } = entry
        else {
            return None;
        };
        if let Some(expected) = connection_id {
            if expected != identity.connection_id {
                return None;
            }
        } else {
            connection_id = Some(identity.connection_id);
            revision = identity.revision;
        }
        items.push(platform::windows::drag_drop::RemoteDragSourceItem {
            path: identity.path.clone(),
            name: name.clone(),
            is_directory: *is_directory,
        });
    }
    Some(platform::windows::drag_drop::RemoteDragPayload {
        process_id: std::process::id(),
        connection_id: connection_id?,
        revision,
        items,
    })
}

pub(super) const CMD_ADD_WEBDAV_LOCATION: i32 = 221;
pub(super) const CMD_EDIT_WEBDAV_LOCATION: i32 = 222;
pub(super) const CMD_WEBDAV_DOWNLOAD: i32 = 223;
pub(super) const CMD_WEBDAV_OPEN: i32 = 224;
pub(super) const CMD_WEBDAV_NEW_FOLDER: i32 = 225;
pub(super) const CMD_WEBDAV_UPLOAD_FILES: i32 = 226;
pub(super) const CMD_WEBDAV_UPLOAD_FOLDER: i32 = 227;
pub(super) const CMD_WEBDAV_COPY: i32 = 228;
pub(super) const CMD_WEBDAV_CUT: i32 = 229;
pub(super) const CMD_WEBDAV_PASTE: i32 = 230;
pub(super) const CMD_WEBDAV_RENAME: i32 = 231;
pub(super) const CMD_WEBDAV_DELETE: i32 = 232;

pub(super) fn entry_menu_rows(
    language: Language,
    directory: bool,
    selected_count: usize,
    can_paste: bool,
) -> Vec<super::ContextCommandRow> {
    let text = |chinese: &'static str, english: &'static str| {
        if language == Language::Chinese {
            chinese
        } else {
            english
        }
    };
    vec![
        super::quick_menu_row(
            CMD_WEBDAV_OPEN,
            0,
            if directory {
                text("打开", "Open")
            } else {
                text("下载并打开", "Download and open")
            },
            selected_count == 1 || !directory,
            false,
            false,
        ),
        super::quick_menu_row(
            CMD_WEBDAV_DOWNLOAD,
            0,
            text("下载到“下载”文件夹", "Download to Downloads"),
            selected_count > 0,
            false,
            false,
        ),
        super::quick_menu_separator(),
        super::quick_menu_row(
            CMD_WEBDAV_COPY,
            0,
            text("复制", "Copy"),
            selected_count > 0,
            false,
            false,
        ),
        super::quick_menu_row(
            CMD_WEBDAV_CUT,
            0,
            text("剪切", "Cut"),
            selected_count > 0,
            false,
            false,
        ),
        super::quick_menu_row(
            CMD_WEBDAV_PASTE,
            0,
            text("粘贴", "Paste"),
            can_paste,
            false,
            false,
        ),
        super::quick_menu_row(
            CMD_WEBDAV_RENAME,
            0,
            text("重命名", "Rename"),
            selected_count == 1,
            false,
            false,
        ),
        super::quick_menu_row(
            CMD_WEBDAV_DELETE,
            0,
            text("永久删除", "Delete permanently"),
            selected_count > 0,
            false,
            false,
        ),
    ]
}

pub(super) fn background_menu_rows(
    language: Language,
    can_paste: bool,
) -> Vec<super::ContextCommandRow> {
    let text = |chinese: &'static str, english: &'static str| {
        if language == Language::Chinese {
            chinese
        } else {
            english
        }
    };
    vec![
        super::quick_menu_row(
            CMD_WEBDAV_NEW_FOLDER,
            0,
            text("新建文件夹", "New folder"),
            true,
            false,
            false,
        ),
        super::quick_menu_row(
            CMD_WEBDAV_UPLOAD_FILES,
            0,
            text("上传文件…", "Upload files…"),
            true,
            false,
            false,
        ),
        super::quick_menu_row(
            CMD_WEBDAV_UPLOAD_FOLDER,
            0,
            text("上传文件夹…", "Upload folder…"),
            true,
            false,
            false,
        ),
        super::quick_menu_separator(),
        super::quick_menu_row(
            CMD_WEBDAV_PASTE,
            0,
            text("粘贴", "Paste"),
            can_paste,
            false,
            false,
        ),
        super::quick_menu_row(
            super::CMD_REFRESH,
            0,
            text("刷新", "Refresh"),
            true,
            false,
            false,
        ),
    ]
}

pub(super) fn location_is_remote(app: &AppState) -> bool {
    app.active()
        .visible_location()
        .is_some_and(|location| matches!(location, NavigationLocation::WebDav(_)))
}

pub(super) fn is_entry_cut(app: &AppState, entry: &crate::domain::FileEntry) -> bool {
    if let Some(webdav) = entry.webdav.as_ref() {
        return app.webdav_clipboard.as_ref().is_some_and(|clipboard| {
            clipboard.cut
                && clipboard.connection_id == webdav.connection_id
                && clipboard.items.iter().any(|item| item.path == webdav.path)
        });
    }
    app.cut_paths.contains(&entry.path())
}

pub(super) fn can_paste_into_remote(app: &AppState, place: &WebDavPlace) -> bool {
    let webdav_current = app.webdav_clipboard.as_ref().is_some_and(|clipboard| {
        clipboard.connection_id == place.connection_id
            && !clipboard.items.is_empty()
            && app
                .clipboard_sequence
                .is_none_or(|seq| seq == clipboard.sequence)
    });
    webdav_current || app.clipboard_has_files
}

pub(super) fn wire_window(ui: &super::WebDavLocationWindow, state: SharedSessions) {
    super::configure_secondary_dialog_window(ui);
    ui.window().on_close_requested({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_safe_cancel();
            }
            slint::CloseRequestResponse::KeepWindowShown
        }
    });
    let weak = ui.as_weak();
    ui.on_safe_cancel(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_password("".into());
            ui.set_location_id("".into());
            let _ = ui.hide();
        }
    });
    let weak = ui.as_weak();
    ui.on_drag_window(move || {
        if let Some(ui) = weak.upgrade() {
            super::begin_component_window_drag(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_save(move || {
        let Some(ui) = weak.upgrade() else { return };
        let saved = state
            .lock()
            .ok()
            .is_some_and(|mut app| save_from_dialog(&ui, &mut app));
        if saved {
            ui.set_password("".into());
            let _ = ui.hide();
            refresh_all_windows(&state, RefreshRegions::SIDEBAR | RefreshRegions::HOME);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_158_completed_and_metadata_webdav_jobs_follow_operation_window_rules() {
        dismiss_finished_transfers();
        // 1. CreateFolder / Rename > 800ms must not auto-open the File operations window.
        let (folder_id, _) = push_job(
            RemoteJobKind::CreateFolder,
            "New folder".to_owned(),
            "/dav/mount".to_owned(),
            None,
            Language::English,
        );
        if let Ok(mut jobs) = transfers().lock()
            && let Some(job) = jobs.iter_mut().find(|j| j.id == folder_id)
        {
            job.started = Instant::now() - Duration::from_secs(2);
        }
        assert!(!should_auto_open_operation_window());
        finish_job(
            folder_id,
            RemoteJobKind::CreateFolder,
            Ok(()),
            Language::English,
        );
        assert!(!has_transfer());

        // 2. Upload > 800ms opens the window, and completion clears it immediately.
        let (upload_id, _) = push_job(
            RemoteJobKind::Upload,
            "photo.jpg".to_owned(),
            "/dav/mount".to_owned(),
            Some(1024),
            Language::English,
        );
        if let Ok(mut jobs) = transfers().lock()
            && let Some(job) = jobs.iter_mut().find(|j| j.id == upload_id)
        {
            job.started = Instant::now() - Duration::from_secs(2);
        }
        assert!(should_auto_open_operation_window());
        finish_job(upload_id, RemoteJobKind::Upload, Ok(()), Language::English);
        assert!(!has_transfer());
        assert!(transfer_rows(Language::English).is_empty());

        // 3. Failure remains visible until dismissed.
        let (fail_id, _) = push_job(
            RemoteJobKind::Upload,
            "bad.jpg".to_owned(),
            "/dav/mount".to_owned(),
            Some(1024),
            Language::English,
        );
        finish_job(
            fail_id,
            RemoteJobKind::Upload,
            Err(Failure::Forbidden),
            Language::English,
        );
        assert!(has_transfer());
        assert!(should_auto_open_operation_window());
        assert_eq!(transfer_rows(Language::English).len(), 1);
        dismiss_finished_transfers();
        assert!(!has_transfer());
    }
}
