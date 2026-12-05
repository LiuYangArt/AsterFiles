use std::{
    ffi::{OsStr, OsString, c_void},
    fmt,
    mem::zeroed,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    process::Command,
    ptr,
    sync::{Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
        ERROR_PIPE_BUSY, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, HWND,
        INVALID_HANDLE_VALUE, LPARAM, LRESULT, WPARAM,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, GetDriveTypeW, OPEN_EXISTING, ReadFile, WriteFile,
    },
    System::{
        DataExchange::COPYDATASTRUCT,
        IO::OVERLAPPED,
        Pipes::WaitNamedPipeW,
        Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
        Threading::CreateEventW,
    },
    UI::WindowsAndMessaging::{
        CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        EnumWindows, FindWindowW, GWLP_USERDATA, GetClassNameW, GetMessageW, GetWindowLongPtrW,
        HWND_MESSAGE, KillTimer, MSG, PostQuitMessage, RegisterClassExW, SMTO_ABORTIFHUNG,
        SendMessageTimeoutW, SetTimer, SetWindowLongPtrW, TranslateMessage, WM_COPYDATA,
        WM_NCCREATE, WM_TIMER, WM_USER, WNDCLASSEXW,
    },
};
const IPC_CLASS: &str = "EVERYTHING_TASKBAR_NOTIFICATION";
const REPLY_CLASS: &str = "AsterFiles_Everything_IPC_Reply";
const QUERY2: usize = 18;
const REPLY: usize = 0x41535445;
const HEADER: usize = 28;
const LIST_HEADER: usize = 20;
const ITEM_SIZE: usize = 8;
const REQ_NAME: u32 = 1;
const REQ_PATH: u32 = 2;
const REQ_FULL: u32 = 4;
const REQ_SIZE: u32 = 0x10;
const REQ_CREATED: u32 = 0x20;
const REQ_MODIFIED: u32 = 0x40;
const REQ_ATTRIBUTES: u32 = 0x100;
const REQ_HIGHLIGHTED_NAME: u32 = 0x2000;
const EVERYTHING3_FOLDER_SIZE_COMMAND: u32 = 18;
const EVERYTHING3_RESPONSE_OK_MORE_DATA: u32 = 100;
const EVERYTHING3_RESPONSE_OK: u32 = 200;
const EVERYTHING3_RESPONSE_BAD_REQUEST: u32 = 400;
const EVERYTHING3_RESPONSE_CANCELLED: u32 = 401;
const EVERYTHING3_RESPONSE_NOT_FOUND: u32 = 404;
const EVERYTHING3_RESPONSE_OUT_OF_MEMORY: u32 = 500;
const EVERYTHING3_RESPONSE_INVALID_COMMAND: u32 = 501;
const EVERYTHING3_UINT64_MAX: u64 = u64::MAX;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformEverythingConfig {
    pub executable_path: PathBuf,
    pub instance_name: String,
    pub allow_start: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EverythingInstallation {
    pub executable_path: PathBuf,
    pub instance_name: String,
    pub running: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EverythingVersion {
    pub major: u32,
    pub minor: u32,
    pub revision: u32,
    pub build: u32,
}
impl fmt::Display for EverythingVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}.{}.{}.{}",
            self.major, self.minor, self.revision, self.build
        )
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EverythingStatus {
    pub version: EverythingVersion,
    pub instance_name: String,
    pub database_loaded: bool,
    pub folder_size_indexed: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)]
pub enum EverythingSort {
    #[default]
    NameAscending,
    NameDescending,
    PathAscending,
    PathDescending,
    ExtensionAscending,
    ExtensionDescending,
    SizeAscending,
    SizeDescending,
    CreatedAscending,
    CreatedDescending,
    ModifiedAscending,
    ModifiedDescending,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EverythingItemKind {
    #[default]
    Any,
    Files,
    Folders,
}
impl EverythingSort {
    fn ipc(self) -> u32 {
        match self {
            Self::NameAscending => 1,
            Self::NameDescending => 2,
            Self::PathAscending => 3,
            Self::PathDescending => 4,
            Self::ExtensionAscending => 9,
            Self::ExtensionDescending => 10,
            Self::SizeAscending => 5,
            Self::SizeDescending => 6,
            Self::CreatedAscending => 11,
            Self::CreatedDescending => 12,
            Self::ModifiedAscending => 13,
            Self::ModifiedDescending => 14,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EverythingSearchRequest {
    pub query: String,
    pub scope: Option<PathBuf>,
    pub offset: u32,
    pub max_results: u32,
    pub sort: EverythingSort,
    pub item_kind: EverythingItemKind,
    pub recursive: bool,
}
impl EverythingSearchRequest {
    pub fn new(query: impl Into<String>, scope: Option<PathBuf>) -> Self {
        Self {
            query: query.into(),
            scope,
            offset: 0,
            max_results: 256,
            sort: Default::default(),
            item_kind: Default::default(),
            recursive: true,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EverythingSearchPage {
    pub total: u32,
    pub offset: u32,
    pub items: Vec<EverythingSearchItem>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EverythingSearchItem {
    pub path: PathBuf,
    pub name: OsString,
    pub parent: PathBuf,
    pub size: Option<u64>,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub is_directory: bool,
    pub icon_requires_path: bool,
    pub name_highlights: Vec<EverythingHighlightSegment>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EverythingHighlightSegment {
    pub text: String,
    pub highlighted: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EverythingFolderSize {
    Indexed(u64),
    NotIndexed,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EverythingError {
    NotConfigured,
    InvalidExecutable(PathBuf),
    NotRunning(String),
    Timeout,
    UnsupportedVersion(EverythingVersion),
    UnsupportedArchitecture,
    DatabaseNotLoaded,
    QueryRejected,
    FolderSizePipeUnavailable(String),
    FolderSizeDisconnected,
    FolderSizeRejected(u32),
    Protocol(String),
    StartFailed(String),
    Windows(u32),
}
impl fmt::Display for EverythingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured => write!(f, "Everything is not configured"),
            Self::InvalidExecutable(p) => {
                write!(f, "invalid Everything executable: {}", p.display())
            }
            Self::NotRunning(i) => write!(f, "Everything instance is not running: {i}"),
            Self::Timeout => write!(f, "Everything IPC timed out"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported Everything version: {v}"),
            Self::UnsupportedArchitecture => write!(f, "Everything x64 is required"),
            Self::DatabaseNotLoaded => write!(f, "Everything database is not loaded"),
            Self::QueryRejected => write!(f, "Everything rejected the query"),
            Self::FolderSizePipeUnavailable(i) => {
                write!(f, "Everything folder-size IPC pipe is unavailable: {i}")
            }
            Self::FolderSizeDisconnected => {
                write!(f, "Everything folder-size IPC pipe disconnected")
            }
            Self::FolderSizeRejected(code) => {
                write!(f, "Everything folder-size IPC rejected the request: {code}")
            }
            Self::Protocol(m) => write!(f, "invalid Everything response: {m}"),
            Self::StartFailed(m) => write!(f, "failed to start Everything: {m}"),
            Self::Windows(c) => write!(f, "Windows error {c}"),
        }
    }
}
impl std::error::Error for EverythingError {}
#[derive(Debug)]
pub struct EverythingClient {
    config: PlatformEverythingConfig,
    folder_size_pipe: Mutex<Option<Everything3Pipe>>,
}

impl Clone for EverythingClient {
    fn clone(&self) -> Self {
        Self {
            config: self.config.clone(),
            folder_size_pipe: Mutex::new(None),
        }
    }
}
impl EverythingClient {
    pub fn new(config: PlatformEverythingConfig) -> Result<Self, EverythingError> {
        if config.instance_name.contains(['\0', '(', ')']) {
            Err(EverythingError::NotConfigured)
        } else {
            Ok(Self {
                config,
                folder_size_pipe: Mutex::new(None),
            })
        }
    }
    pub fn discover() -> Vec<EverythingInstallation> {
        let running = running_instances();
        let mut found = registry_installations();
        for instance in running {
            if let Some(item) = found
                .iter_mut()
                .find(|x| x.instance_name.eq_ignore_ascii_case(&instance))
            {
                item.running = true
            } else {
                found.push(EverythingInstallation {
                    executable_path: PathBuf::new(),
                    instance_name: instance,
                    running: true,
                })
            }
        }
        for path in common_paths() {
            if path.is_file() && !found.iter().any(|x| x.executable_path == path) {
                found.push(EverythingInstallation {
                    executable_path: path,
                    instance_name: String::new(),
                    running: false,
                })
            }
        }
        found
    }
    pub fn status(&self, timeout: Duration) -> Result<EverythingStatus, EverythingError> {
        if !self.config.executable_path.is_file() {
            return Err(EverythingError::InvalidExecutable(
                self.config.executable_path.clone(),
            ));
        }
        let w = self.window()?;
        let version = EverythingVersion {
            major: send(w, 0, 0, timeout)? as u32,
            minor: send(w, 1, 0, timeout)? as u32,
            revision: send(w, 2, 0, timeout)? as u32,
            build: send(w, 3, 0, timeout)? as u32,
        };
        if version.major != 1 || version.minor < 5 {
            return Err(EverythingError::UnsupportedVersion(version));
        }
        if send(w, 5, 0, timeout)? != 2 {
            return Err(EverythingError::UnsupportedArchitecture);
        }
        Ok(EverythingStatus {
            version,
            instance_name: self.config.instance_name.clone(),
            database_loaded: send(w, 401, 0, timeout)? != 0,
            folder_size_indexed: send(w, 411, 2, timeout)? != 0,
        })
    }
    pub fn start(&self) -> Result<(), EverythingError> {
        if !self.config.allow_start {
            return Err(EverythingError::StartFailed(
                "starting Everything is disabled".into(),
            ));
        }
        if !self.config.executable_path.is_file() {
            return Err(EverythingError::InvalidExecutable(
                self.config.executable_path.clone(),
            ));
        }
        let mut c = Command::new(&self.config.executable_path);
        if !self.config.instance_name.is_empty() {
            c.arg("-instance").arg(&self.config.instance_name);
        }
        c.arg("-startup")
            .spawn()
            .map(|_| ())
            .map_err(|e| EverythingError::StartFailed(e.to_string()))
    }
    pub fn search(
        &self,
        r: &EverythingSearchRequest,
        timeout: Duration,
    ) -> Result<EverythingSearchPage, EverythingError> {
        if !self.status(timeout)?.database_loaded {
            return Err(EverythingError::DatabaseNotLoaded);
        }
        query_ipc(
            self.window()?,
            &compose_typed_search(r.scope.as_deref(), &r.query, r.item_kind, r.recursive),
            r.offset,
            r.max_results.min(4096),
            r.sort,
            timeout,
        )
    }
    pub fn folder_size(
        &self,
        path: &Path,
        timeout: Duration,
    ) -> Result<EverythingFolderSize, EverythingError> {
        let deadline = std::time::Instant::now() + timeout;
        let status = self.status(remaining(deadline)?)?;
        if !status.database_loaded || !status.folder_size_indexed {
            return Ok(EverythingFolderSize::NotIndexed);
        }
        let query_path = normalize_folder_size_path(path)?;
        let first = self.query_folder_size(&query_path, remaining(deadline)?)?;
        if !matches!(
            first,
            EverythingFolderSize::Indexed(0) | EverythingFolderSize::NotIndexed
        ) || is_network_path(path)
        {
            return Ok(first);
        }
        let Ok(resolved) = std::fs::canonicalize(path) else {
            return Ok(first);
        };
        let resolved_query = normalize_folder_size_path(&resolved)?;
        if resolved_query == query_path {
            return Ok(first);
        }
        self.query_folder_size(&resolved_query, remaining(deadline)?)
    }

    fn query_folder_size(
        &self,
        path: &[u8],
        timeout: Duration,
    ) -> Result<EverythingFolderSize, EverythingError> {
        let pipe_name = everything3_pipe_name(&self.config.instance_name);
        let mut connection = self
            .folder_size_pipe
            .lock()
            .map_err(|_| EverythingError::FolderSizeDisconnected)?;
        for attempt in 0..=1 {
            if connection.is_none() {
                *connection = Some(Everything3Pipe::connect(
                    &pipe_name,
                    &self.config.instance_name,
                    timeout,
                )?);
            }
            let result = connection.as_ref().unwrap().folder_size(path, timeout);
            if result.is_err() {
                *connection = None;
            }
            if matches!(result, Err(EverythingError::FolderSizeDisconnected)) && attempt == 0 {
                continue;
            }
            return result;
        }
        Err(EverythingError::FolderSizeDisconnected)
    }
    fn window(&self) -> Result<HWND, EverythingError> {
        let class = wide(instance_class(&self.config.instance_name));
        // SAFETY: The class buffer is NUL-terminated and lives through the lookup; the returned HWND is
        // borrowed.
        let w = unsafe { FindWindowW(class.as_ptr(), ptr::null()) };
        if w.is_null() {
            Err(EverythingError::NotRunning(
                self.config.instance_name.clone(),
            ))
        } else {
            Ok(w)
        }
    }
}
pub fn compose_search(scope: Option<&Path>, user_query: &str, recursive: bool) -> String {
    let q = user_query.trim();
    match scope {
        Some(path) => {
            let scope = format!(
                "{}:{}",
                if recursive { "ancestor" } else { "parent" },
                encode_function_argument(&path.as_os_str().to_string_lossy())
            );
            if q.is_empty() {
                scope
            } else {
                format!("<{scope}> {q}")
            }
        }
        None => q.to_owned(),
    }
}

fn compose_typed_search(
    scope: Option<&Path>,
    user_query: &str,
    item_kind: EverythingItemKind,
    recursive: bool,
) -> String {
    let base = compose_search(scope, user_query, recursive);
    let kind = match item_kind {
        EverythingItemKind::Any => return base,
        EverythingItemKind::Files => "file:",
        EverythingItemKind::Folders => "folder:",
    };
    if base.is_empty() {
        kind.to_owned()
    } else {
        format!("{kind} <{base}>")
    }
}
fn encode_function_argument(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for character in value.chars() {
        if character.is_alphanumeric() || matches!(character, '\\' | ':' | '.' | '_' | '-') {
            encoded.push(character);
        } else {
            encoded.push_str(&format!("#{}:", character as u32));
        }
    }
    encoded
}

fn instance_class(i: &str) -> String {
    if i.is_empty() {
        IPC_CLASS.into()
    } else {
        format!("{IPC_CLASS}_({i})")
    }
}
fn send(w: HWND, cmd: usize, arg: isize, timeout: Duration) -> Result<usize, EverythingError> {
    let mut result = 0;
    // SAFETY: The target is the discovered Everything HWND; result is writable for this synchronous scalar
    // IPC call.
    let ok = unsafe {
        SendMessageTimeoutW(
            w,
            WM_USER,
            cmd,
            arg,
            SMTO_ABORTIFHUNG,
            millis(timeout),
            &mut result,
        )
    };
    if ok == 0 {
        // SAFETY: GetLastError reads this thread's status immediately after the failed message send.
        let code = unsafe { GetLastError() };
        if code == 1460 {
            Err(EverythingError::Timeout)
        } else {
            Err(EverythingError::Windows(code))
        }
    } else {
        Ok(result)
    }
}
fn query_ipc(
    target: HWND,
    q: &str,
    offset: u32,
    max: u32,
    sort: EverythingSort,
    timeout: Duration,
) -> Result<EverythingSearchPage, EverythingError> {
    register_reply()?;
    let mut state = ReplyState::default();
    let class = wide(REPLY_CLASS);
    // SAFETY: The registered procedure uses state only on this thread; its stack allocation outlives the
    // message-only window.
    let w = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            ptr::null_mut(),
            (&mut state as *mut ReplyState).cast(),
        )
    };
    if w.is_null() {
        return Err(last_error());
    }
    let flags = REQ_NAME
        | REQ_PATH
        | REQ_FULL
        | REQ_SIZE
        | REQ_CREATED
        | REQ_MODIFIED
        | REQ_ATTRIBUTES
        | REQ_HIGHLIGHTED_NAME;
    let bytes = encode_query(w, q, offset, max, flags, sort.ipc());
    let cds = COPYDATASTRUCT {
        dwData: QUERY2,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr().cast_mut().cast::<c_void>(),
    };
    let mut accepted = 0;
    // SAFETY: cds and its byte buffer remain alive during WM_COPYDATA dispatch, and accepted is a writable
    // result slot.
    let ok = unsafe {
        SendMessageTimeoutW(
            target,
            WM_COPYDATA,
            w as WPARAM,
            (&cds as *const COPYDATASTRUCT) as LPARAM,
            SMTO_ABORTIFHUNG,
            millis(timeout),
            &mut accepted,
        )
    };
    if ok == 0 || accepted == 0 {
        // SAFETY: This thread owns the reply window, and destroying it ends callbacks using the borrowed
        // stack state.
        unsafe { DestroyWindow(w) };
        return if ok == 0 {
            Err(last_error())
        } else {
            Err(EverythingError::QueryRejected)
        };
    }
    // SAFETY: The live reply window belongs to this worker thread; a null callback routes timer messages to
    // its procedure.
    let timer = unsafe { SetTimer(w, 1, millis(timeout), None) };
    if timer == 0 {
        // SAFETY: The timer failed before the message loop; this thread still owns the reply window and its
        // state.
        unsafe { DestroyWindow(w) };
        return Err(last_error());
    }
    // SAFETY: MSG contains only integers and nullable pointers, so zero is a valid initial output value.
    let mut msg = unsafe { zeroed::<MSG>() };
    // SAFETY: msg is a writable MSG, and the owning thread keeps the reply window and state alive while
    // pumping.
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        // SAFETY: GetMessageW succeeded, so msg is initialized; both calls consume it synchronously on this
        // window thread.
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // SAFETY: The worker owns this timer and window; neither is used after cleanup, before the stack state
    // is read.
    unsafe {
        KillTimer(w, timer);
        DestroyWindow(w);
    }
    state.result.unwrap_or(Err(EverythingError::Timeout))
}
#[derive(Default)]
struct ReplyState {
    result: Option<Result<EverythingSearchPage, EverythingError>>,
}
// SAFETY: Windows invokes this registered procedure on the reply-window thread with native message payload
// lifetimes.
unsafe extern "system" fn reply_proc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: WM_NCCREATE supplies a CREATESTRUCTW that is valid for this callback; lpCreateParams came
        // from query_ipc.
        let c = unsafe { &*(lp as *const CREATESTRUCTW) };
        // SAFETY: The stored pointer targets query_ipc's stack state, which outlives this window and all
        // its callbacks.
        unsafe { SetWindowLongPtrW(w, GWLP_USERDATA, c.lpCreateParams as isize) };
        return 1;
    }
    // SAFETY: This reads the pointer stored during WM_NCCREATE; it is checked before either dereference
    // below.
    let state = unsafe { GetWindowLongPtrW(w, GWLP_USERDATA) as *mut ReplyState };
    if msg == WM_COPYDATA && !state.is_null() {
        // SAFETY: WM_COPYDATA supplies a COPYDATASTRUCT valid for this callback; no reference escapes the
        // procedure.
        let cds = unsafe { &*(lp as *const COPYDATASTRUCT) };
        if cds.dwData == REPLY && !cds.lpData.is_null() {
            let bytes =
                // SAFETY: Windows keeps the non-null WM_COPYDATA buffer readable for cbData bytes until
                // this callback returns.
                unsafe { std::slice::from_raw_parts(cds.lpData.cast::<u8>(), cds.cbData as usize) };
            // SAFETY: The non-null state belongs to this window thread, and parsing copies all data before
            // the message buffer expires.
            unsafe {
                (*state).result = Some(parse_results(bytes));
                PostQuitMessage(0)
            };
            return 1;
        }
    } else if msg == WM_TIMER && !state.is_null() {
        // SAFETY: The non-null state remains owned by query_ipc until its window is destroyed on this same
        // thread.
        unsafe {
            (*state).result = Some(Err(EverythingError::Timeout));
            PostQuitMessage(0)
        };
        return 0;
    }
    // SAFETY: Unprocessed messages retain their original native parameters and are forwarded on the
    // window's owning thread.
    unsafe { DefWindowProcW(w, msg, wp, lp) }
}
fn register_reply() -> Result<(), EverythingError> {
    static REG: OnceLock<Result<(), u32>> = OnceLock::new();
    (*REG.get_or_init(|| {
        let class = wide(REPLY_CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(reply_proc),
            lpszClassName: class.as_ptr(),
            // SAFETY: The remaining WNDCLASSEXW fields are scalar flags or optional pointers for which zero
            // is valid.
            ..unsafe { zeroed() }
        };
        // SAFETY: wc has the correct size, a static callback and a live NUL-terminated class name; Windows
        // copies the class data.
        if unsafe { RegisterClassExW(&wc) } == 0 {
            // SAFETY: This reads the registration error before another Win32 call can overwrite the
            // thread-local status.
            let code = unsafe { GetLastError() };
            if code != 1410 {
                return Err(code);
            }
        }
        Ok(())
    }))
    .map_err(EverythingError::Windows)
}
fn encode_query(w: HWND, q: &str, offset: u32, max: u32, flags: u32, sort: u32) -> Vec<u8> {
    let text = q.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let mut b = vec![0; HEADER + text.len() * 2];
    for (o, v) in [
        (0, w as usize as u32),
        (4, REPLY as u32),
        (8, 0),
        (12, offset),
        (16, max),
        (20, flags),
        (24, sort),
    ] {
        put32(&mut b, o, v)
    }
    for (i, u) in text.into_iter().enumerate() {
        b[HEADER + i * 2..HEADER + i * 2 + 2].copy_from_slice(&u.to_le_bytes())
    }
    b
}
fn parse_results(b: &[u8]) -> Result<EverythingSearchPage, EverythingError> {
    if b.len() < LIST_HEADER {
        return protocol("truncated response header");
    }
    let total = get32(b, 0)?;
    let count = get32(b, 4)? as usize;
    let offset = get32(b, 8)?;
    let flags = get32(b, 12)?;
    let table = LIST_HEADER
        .checked_add(
            count
                .checked_mul(ITEM_SIZE)
                .ok_or_else(|| EverythingError::Protocol("item overflow".into()))?,
        )
        .ok_or_else(|| EverythingError::Protocol("table overflow".into()))?;
    if table > b.len() {
        return protocol("truncated item table");
    }
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let o = LIST_HEADER + i * ITEM_SIZE;
        let item_flags = get32(b, o)?;
        let data = get32(b, o + 4)? as usize;
        if data < table || data > b.len() {
            return protocol("invalid item offset");
        }
        items.push(parse_item(b, data, flags, item_flags)?)
    }
    Ok(EverythingSearchPage {
        total,
        offset,
        items,
    })
}
fn parse_item(
    b: &[u8],
    mut c: usize,
    flags: u32,
    item_flags: u32,
) -> Result<EverythingSearchItem, EverythingError> {
    let mut name = None;
    let mut parent = None;
    let mut full = None;
    let mut size = None;
    let mut created = None;
    let mut modified = None;
    let mut attributes = 0;
    let mut name_highlights = Vec::new();
    if flags & REQ_NAME != 0 {
        name = Some(get_wide(b, &mut c)?)
    }
    if flags & REQ_PATH != 0 {
        parent = Some(get_wide(b, &mut c)?)
    }
    if flags & REQ_FULL != 0 {
        full = Some(get_wide(b, &mut c)?)
    }
    if flags & REQ_SIZE != 0 {
        size = Some(get64a(b, &mut c)?)
    }
    if flags & REQ_CREATED != 0 {
        created = filetime(get64a(b, &mut c)?)
    }
    if flags & REQ_MODIFIED != 0 {
        modified = filetime(get64a(b, &mut c)?)
    }
    if flags & REQ_ATTRIBUTES != 0 {
        attributes = get32a(b, &mut c)?
    }
    if flags & REQ_HIGHLIGHTED_NAME != 0 {
        let marked = get_wide(b, &mut c)?;
        name_highlights = parse_highlighted_name(&marked.to_string_lossy());
    }
    let path =
        PathBuf::from(full.ok_or_else(|| EverythingError::Protocol("missing full path".into()))?);
    Ok(EverythingSearchItem {
        name: name.unwrap_or_else(|| path.file_name().unwrap_or_default().to_os_string()),
        parent: parent
            .map(PathBuf::from)
            .unwrap_or_else(|| path.parent().unwrap_or(Path::new("")).into()),
        path,
        size,
        created,
        modified,
        is_directory: item_flags & 1 != 0 || attributes & 0x10 != 0,
        icon_requires_path: crate::fs::directory_icon_requires_path(
            item_flags & 1 != 0 || attributes & 0x10 != 0,
            attributes,
        ),
        name_highlights,
    })
}
fn parse_highlighted_name(marked: &str) -> Vec<EverythingHighlightSegment> {
    let mut segments = Vec::new();
    let mut text = String::new();
    let mut highlighted = false;
    let mut characters = marked.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '*' {
            text.push(character);
            continue;
        }
        if characters.peek() == Some(&'*') {
            characters.next();
            text.push('*');
            continue;
        }
        if !text.is_empty() {
            segments.push(EverythingHighlightSegment {
                text: std::mem::take(&mut text),
                highlighted,
            });
        }
        highlighted = !highlighted;
    }
    if !text.is_empty() {
        segments.push(EverythingHighlightSegment { text, highlighted });
    }
    segments
}
fn get_wide(b: &[u8], c: &mut usize) -> Result<OsString, EverythingError> {
    let len = get32a(b, c)? as usize;
    let n = (len + 1)
        .checked_mul(2)
        .ok_or_else(|| EverythingError::Protocol("string overflow".into()))?;
    let end = c
        .checked_add(n)
        .ok_or_else(|| EverythingError::Protocol("offset overflow".into()))?;
    let data = b
        .get(*c..end)
        .ok_or_else(|| EverythingError::Protocol("truncated string".into()))?;
    if data[data.len() - 2..] != [0, 0] {
        return protocol("unterminated string");
    }
    let units = data[..len * 2]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| u16::from_le_bytes([x[0], x[1]]))
        .collect::<Vec<_>>();
    *c = end;
    Ok(OsString::from_wide(&units))
}
fn get32(b: &[u8], o: usize) -> Result<u32, EverythingError> {
    let x = b
        .get(o..o + 4)
        .ok_or_else(|| EverythingError::Protocol("truncated u32".into()))?;
    Ok(u32::from_le_bytes(x.try_into().unwrap()))
}
fn get32a(b: &[u8], c: &mut usize) -> Result<u32, EverythingError> {
    let v = get32(b, *c)?;
    *c += 4;
    Ok(v)
}
fn get64a(b: &[u8], c: &mut usize) -> Result<u64, EverythingError> {
    let x = b
        .get(*c..*c + 8)
        .ok_or_else(|| EverythingError::Protocol("truncated u64".into()))?;
    *c += 8;
    Ok(u64::from_le_bytes(x.try_into().unwrap()))
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes())
}
#[derive(Debug)]
struct Everything3Pipe {
    handle: HANDLE,
}

// SAFETY: The pipe HANDLE is not thread-affine; its unique wrapper moves under the client mutex with no
// concurrent transaction.
unsafe impl Send for Everything3Pipe {}

impl Everything3Pipe {
    fn connect(
        pipe_name: &[u16],
        instance_name: &str,
        timeout: Duration,
    ) -> Result<Self, EverythingError> {
        let timeout_ms = millis(timeout);
        // SAFETY: pipe_name is NUL-terminated by everything3_pipe_name; the returned overlapped handle is
        // uniquely owned here.
        let mut handle = unsafe {
            CreateFileW(
                pipe_name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        // SAFETY: This checks the status of the immediately preceding CreateFileW failure on this thread.
        if handle == INVALID_HANDLE_VALUE && unsafe { GetLastError() } == ERROR_PIPE_BUSY {
            // SAFETY: The NUL-terminated pipe-name buffer remains alive throughout the bounded wait.
            if unsafe { WaitNamedPipeW(pipe_name.as_ptr(), timeout_ms) } == 0 {
                // SAFETY: This reads the error from the failed pipe wait before any intervening Win32 call.
                return if unsafe { GetLastError() } == ERROR_PIPE_BUSY {
                    Err(EverythingError::Timeout)
                } else {
                    Err(EverythingError::FolderSizePipeUnavailable(
                        instance_name.to_owned(),
                    ))
                };
            }
            // SAFETY: The same live NUL-terminated name is reused; a successful retry transfers one handle
            // into this wrapper.
            handle = unsafe {
                CreateFileW(
                    pipe_name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    ptr::null_mut(),
                )
            };
        }
        if handle == INVALID_HANDLE_VALUE {
            Err(EverythingError::FolderSizePipeUnavailable(
                instance_name.to_owned(),
            ))
        } else {
            Ok(Self { handle })
        }
    }

    fn folder_size(
        &self,
        path: &[u8],
        timeout: Duration,
    ) -> Result<EverythingFolderSize, EverythingError> {
        let mut request = Vec::with_capacity(8 + path.len());
        request.extend_from_slice(&EVERYTHING3_FOLDER_SIZE_COMMAND.to_le_bytes());
        request.extend_from_slice(&(path.len() as u32).to_le_bytes());
        request.extend_from_slice(path);
        write_overlapped(self.handle, &request, timeout)?;

        let mut header = [0u8; 8];
        read_overlapped(self.handle, &mut header, timeout)?;
        let code = u32::from_le_bytes(header[..4].try_into().unwrap());
        let size = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
        match code {
            EVERYTHING3_RESPONSE_OK | EVERYTHING3_RESPONSE_OK_MORE_DATA => {
                if size != 8 {
                    if size > 0 {
                        skip_pipe_bytes(self.handle, size, timeout)?;
                    }
                    return protocol("folder-size response is not 8 bytes");
                }
                let mut value = [0u8; 8];
                read_overlapped(self.handle, &mut value, timeout)?;
                Ok(decode_folder_size_value(u64::from_le_bytes(value)))
            }
            code => {
                if size > 0 {
                    skip_pipe_bytes(self.handle, size, timeout)?;
                }
                match code {
                    EVERYTHING3_RESPONSE_NOT_FOUND => {
                        Err(EverythingError::FolderSizeRejected(code))
                    }
                    EVERYTHING3_RESPONSE_BAD_REQUEST
                    | EVERYTHING3_RESPONSE_CANCELLED
                    | EVERYTHING3_RESPONSE_OUT_OF_MEMORY
                    | EVERYTHING3_RESPONSE_INVALID_COMMAND => {
                        Err(EverythingError::FolderSizeRejected(code))
                    }
                    _ => protocol("unknown folder-size response code"),
                }
            }
        }
    }
}

impl Drop for Everything3Pipe {
    fn drop(&mut self) {
        // SAFETY: connect constructs this wrapper only with a valid owned pipe handle; Drop closes that
        // handle exactly once.
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

fn decode_folder_size_value(value: u64) -> EverythingFolderSize {
    if value == EVERYTHING3_UINT64_MAX {
        EverythingFolderSize::NotIndexed
    } else {
        EverythingFolderSize::Indexed(value)
    }
}
fn everything3_pipe_name(instance_name: &str) -> Vec<u16> {
    let mut name = String::from(r"\\.\PIPE\Everything IPC");
    if !instance_name.is_empty() {
        name.push_str(" (");
        name.push_str(instance_name);
        name.push(')');
    }
    wide(name)
}

fn normalize_folder_size_path(path: &Path) -> Result<Vec<u8>, EverythingError> {
    let mut value = String::from_utf16(&path.as_os_str().encode_wide().collect::<Vec<_>>())
        .map_err(|_| EverythingError::Protocol("folder-size path is not valid Unicode".into()))?
        .replace('/', "\\");
    if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
        value = format!(r"\\{rest}");
    } else if let Some(rest) = value.strip_prefix(r"\\?\") {
        value = rest.to_owned();
    }
    while value.len() > 3 && value.ends_with('\\') {
        value.pop();
    }
    if value.is_empty() || value.contains('\0') {
        return Err(EverythingError::Protocol(
            "folder-size path is empty or contains NUL".into(),
        ));
    }
    Ok(value.into_bytes())
}

fn remaining(deadline: std::time::Instant) -> Result<Duration, EverythingError> {
    deadline
        .checked_duration_since(std::time::Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or(EverythingError::Timeout)
}

fn is_network_path(path: &Path) -> bool {
    let text = path.as_os_str().to_string_lossy().replace('/', "\\");
    if text.starts_with(r"\\") && !text.starts_with(r"\\?\") {
        return true;
    }
    let bytes = text.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let root = wide(format!("{}:\\", bytes[0] as char));
    // SAFETY: root is a NUL-terminated drive-root buffer that remains alive for the synchronous query.
    unsafe { GetDriveTypeW(root.as_ptr()) == 4 }
}
fn write_overlapped(
    handle: HANDLE,
    bytes: &[u8],
    timeout: Duration,
) -> Result<(), EverythingError> {
    let mut offset = 0;
    while offset < bytes.len() {
        let written = overlapped_write(handle, &bytes[offset..], timeout)?;
        if written == 0 {
            return Err(EverythingError::FolderSizeDisconnected);
        }
        offset += written;
    }
    Ok(())
}

fn read_overlapped(
    handle: HANDLE,
    bytes: &mut [u8],
    timeout: Duration,
) -> Result<(), EverythingError> {
    let mut offset = 0;
    while offset < bytes.len() {
        let read = overlapped_read(handle, &mut bytes[offset..], timeout)?;
        if read == 0 {
            return Err(EverythingError::FolderSizeDisconnected);
        }
        offset += read;
    }
    Ok(())
}

fn skip_pipe_bytes(
    handle: HANDLE,
    mut remaining: usize,
    timeout: Duration,
) -> Result<(), EverythingError> {
    let mut buffer = [0u8; 256];
    while remaining > 0 {
        let chunk = remaining.min(buffer.len());
        read_overlapped(handle, &mut buffer[..chunk], timeout)?;
        remaining -= chunk;
    }
    Ok(())
}

fn overlapped_read(
    handle: HANDLE,
    bytes: &mut [u8],
    timeout: Duration,
) -> Result<usize, EverythingError> {
    overlapped_io(handle, bytes.as_mut_ptr(), bytes.len(), true, timeout)
}

fn overlapped_write(
    handle: HANDLE,
    bytes: &[u8],
    timeout: Duration,
) -> Result<usize, EverythingError> {
    overlapped_io(
        handle,
        bytes.as_ptr() as *mut u8,
        bytes.len(),
        false,
        timeout,
    )
}

fn overlapped_io(
    handle: HANDLE,
    bytes: *mut u8,
    byte_count: usize,
    reading: bool,
    timeout: Duration,
) -> Result<usize, EverythingError> {
    // SAFETY: Null security and name pointers request default attributes and an unnamed event; success
    // yields an owned handle.
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if event.is_null() {
        return Err(last_error());
    }
    // SAFETY: OVERLAPPED permits a zeroed initial state; the owned event is installed before any I/O
    // starts.
    let mut overlapped: OVERLAPPED = unsafe { zeroed() };
    overlapped.hEvent = event;
    let mut transferred = 0u32;
    // SAFETY: Private callers supply readable/writable storage for byte_count bytes. The buffer,
    // OVERLAPPED and event are retained until finish_overlapped confirms completion.
    let ok = unsafe {
        if reading {
            ReadFile(
                handle,
                bytes,
                byte_count as u32,
                &mut transferred,
                &mut overlapped,
            )
        } else {
            WriteFile(
                handle,
                bytes,
                byte_count as u32,
                &mut transferred,
                &mut overlapped,
            )
        }
    };
    let result = if ok != 0 {
        Ok(transferred as usize)
    } else {
        // SAFETY: This reads the status of the failed ReadFile or WriteFile before any intervening Win32
        // call.
        let code = unsafe { GetLastError() };
        if code != ERROR_IO_PENDING {
            pipe_io_error(code)
        } else {
            // SAFETY: Private callers retain the handle and buffer, and this function retains
            // OVERLAPPED and event until completion, including exceptional wait results.
            match unsafe {
                super::overlapped_io::finish_overlapped(handle, &overlapped, millis(timeout))
            } {
                Ok(transferred) => Ok(transferred as usize),
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                    Err(EverythingError::Timeout)
                }
                Err(error) => pipe_io_error(
                    error
                        .raw_os_error()
                        .expect("native completion has a Windows error") as u32,
                ),
            }
        }
    };
    // SAFETY: This function uniquely owns the event handle returned by CreateEventW and releases that
    // ownership once.
    unsafe {
        CloseHandle(event);
    }
    result
}

fn pipe_io_error(code: u32) -> Result<usize, EverythingError> {
    match code {
        ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_OPERATION_ABORTED => {
            Err(EverythingError::FolderSizeDisconnected)
        }
        _ => Err(EverythingError::Windows(code)),
    }
}
fn protocol<T>(m: &str) -> Result<T, EverythingError> {
    Err(EverythingError::Protocol(m.into()))
}
fn filetime(v: u64) -> Option<SystemTime> {
    let ticks = v.checked_sub(116_444_736_000_000_000)?;
    Some(UNIX_EPOCH + Duration::from_nanos(ticks.saturating_mul(100)))
}
fn registry_installations() -> Vec<EverythingInstallation> {
    [
        (
            HKEY_LOCAL_MACHINE,
            r"Software\voidtools\Everything 1.5a",
            "1.5a",
        ),
        (
            HKEY_CURRENT_USER,
            r"Software\voidtools\Everything 1.5a",
            "1.5a",
        ),
        (HKEY_LOCAL_MACHINE, r"Software\voidtools\Everything", ""),
        (HKEY_CURRENT_USER, r"Software\voidtools\Everything", ""),
    ]
    .into_iter()
    .filter_map(|(root, key, instance)| {
        reg_string(root, key, "ExePath").map(|p| EverythingInstallation {
            executable_path: p.into(),
            instance_name: instance.into(),
            running: false,
        })
    })
    .collect()
}
fn reg_string(root: *mut c_void, key: &str, value: &str) -> Option<OsString> {
    let k = wide(key);
    let v = wide(value);
    let mut bytes = 0;
    // SAFETY: root is a predefined registry key, k/v are NUL-terminated, and bytes is writable for the
    // size-only query.
    let status = unsafe {
        RegGetValueW(
            root,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS || bytes < 2 {
        return None;
    }
    let mut buf = vec![0u16; bytes as usize / 2];
    // SAFETY: buf was sized from the registry byte count; bytes reports its capacity, and a grown value is
    // rejected by RegGetValueW.
    if unsafe {
        RegGetValueW(
            root,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    } != ERROR_SUCCESS
    {
        return None;
    }
    let len = buf.iter().position(|x| *x == 0).unwrap_or(buf.len());
    Some(OsString::from_wide(&buf[..len]))
}
fn common_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in [
        std::env::var_os("ProgramFiles"),
        std::env::var_os("LOCALAPPDATA"),
    ]
    .into_iter()
    .flatten()
    {
        out.push(PathBuf::from(&root).join(r"Everything 1.5a\Everything64.exe"));
        out.push(PathBuf::from(root).join(r"Everything\Everything64.exe"))
    }
    out
}
fn running_instances() -> Vec<String> {
    let mut out = Vec::new();
    // SAFETY: EnumWindows invokes callbacks synchronously; the stack Vec stays live and is only mutated by
    // those callbacks.
    unsafe { EnumWindows(Some(enum_windows), (&mut out as *mut Vec<String>) as LPARAM) };
    out
}
// SAFETY: This callback is registered only for the synchronous enumeration whose context points to its live
// output Vec.
unsafe extern "system" fn enum_windows(w: HWND, ctx: LPARAM) -> i32 {
    let mut buf = [0u16; 256];
    // SAFETY: buf contains 256 writable UTF-16 units, exactly matching the capacity passed to
    // GetClassNameW.
    let len = unsafe { GetClassNameW(w, buf.as_mut_ptr(), 256) };
    if len > 0 {
        let class = String::from_utf16_lossy(&buf[..len as usize]);
        let instance = if class == IPC_CLASS {
            Some(String::new())
        } else {
            class
                .strip_prefix("EVERYTHING_TASKBAR_NOTIFICATION_(")
                .and_then(|x| x.strip_suffix(')'))
                .map(str::to_owned)
        };
        if let Some(i) = instance {
            // SAFETY: ctx came from running_instances' live Vec; callbacks run synchronously without a
            // competing Rust borrow.
            let out = unsafe { &mut *(ctx as *mut Vec<String>) };
            if !out.contains(&i) {
                out.push(i)
            }
        }
    }
    1
}
fn wide(v: impl AsRef<OsStr>) -> Vec<u16> {
    v.as_ref().encode_wide().chain(Some(0)).collect()
}
fn millis(d: Duration) -> u32 {
    d.as_millis().clamp(1, u32::MAX as u128) as u32
}
fn last_error() -> EverythingError {
    // SAFETY: GetLastError reads only the calling thread's Win32 status and retains no pointer or handle.
    let c = unsafe { GetLastError() };
    if c == 1460 {
        EverythingError::Timeout
    } else {
        EverythingError::Windows(c)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scope_keeps_advanced_query_and_encodes_only_the_scope() {
        assert_eq!(
            compose_search(
                Some(Path::new(r#"C:\资料 (A)!|\Emoji 😀\say "hi""#)),
                "ext:png|jpg dm:thisweek",
                true
            ),
            r#"<ancestor:C:\资料#32:#40:A#41:#33:#124:\Emoji#32:#128512:\say#32:#34:hi#34:> ext:png|jpg dm:thisweek"#
        )
    }

    struct Issue180Pipe {
        server: std::fs::File,
        client: std::os::windows::io::OwnedHandle,
    }

    impl Issue180Pipe {
        fn connect() -> Self {
            use std::os::windows::io::FromRawHandle;
            use windows_sys::Win32::{
                Foundation::ERROR_PIPE_CONNECTED,
                Storage::FileSystem::PIPE_ACCESS_DUPLEX,
                System::Pipes::{
                    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE,
                    PIPE_WAIT, SetNamedPipeHandleState,
                },
            };
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let name = wide(format!(
                r"\\.\pipe\asterfiles-issue-180-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            // SAFETY: The NUL-terminated name is borrowed only for creation; success transfers an owned pipe handle.
            let server = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                    1,
                    4096,
                    4096,
                    5000,
                    ptr::null(),
                )
            };
            assert_ne!(server, INVALID_HANDLE_VALUE);
            // SAFETY: CreateNamedPipeW transferred this live handle to the fixture.
            let server_file = unsafe { std::fs::File::from_raw_handle(server) };
            // SAFETY: The pipe name is live and NUL-terminated; success transfers a separate owned client handle.
            let client = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    ptr::null_mut(),
                )
            };
            assert_ne!(client, INVALID_HANDLE_VALUE);
            // SAFETY: CreateFileW transferred this live client handle to the fixture.
            let owned_client =
                unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(client) };
            // SAFETY: The server is owned and has no pending operation; client connected before this call.
            let connected = unsafe { ConnectNamedPipe(server, ptr::null_mut()) };
            // SAFETY: Capture the immediately preceding Win32 status on this thread.
            let code = unsafe { GetLastError() };
            assert!(connected != 0 || code == ERROR_PIPE_CONNECTED);
            let mode = PIPE_READMODE_MESSAGE;
            // SAFETY: The client handle is live; the by-value mode buffer is borrowed synchronously.
            let configured =
                unsafe { SetNamedPipeHandleState(client, &mode, ptr::null(), ptr::null()) };
            assert_ne!(configured, 0);
            Self {
                server: server_file,
                client: owned_client,
            }
        }

        fn client(&self) -> HANDLE {
            use std::os::windows::io::AsRawHandle;
            self.client.as_raw_handle()
        }
    }

    #[test]
    fn issue_180_everything_pipe_timeout_then_read_and_write_reuse() {
        use std::io::{Read, Write};
        let mut pipe = Issue180Pipe::connect();
        let mut reply = [0; 4];
        assert_eq!(
            overlapped_read(pipe.client(), &mut reply, Duration::from_millis(1)),
            Err(EverythingError::Timeout)
        );
        pipe.server.write_all(b"pong").unwrap();
        assert_eq!(
            overlapped_read(pipe.client(), &mut reply, Duration::from_secs(5)),
            Ok(4)
        );
        assert_eq!(&reply, b"pong");
        assert_eq!(
            overlapped_write(pipe.client(), b"ping", Duration::from_secs(5)),
            Ok(4)
        );
        pipe.server.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"ping");
    }

    #[test]
    fn issue_180_signaled_partial_message_preserves_more_data_error() {
        use std::io::Write;
        use windows_sys::Win32::{
            Foundation::ERROR_MORE_DATA,
            System::{
                IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
                Threading::CreateEventW,
            },
        };

        struct PendingRead<'a> {
            handle: HANDLE,
            event: HANDLE,
            overlapped: &'a mut OVERLAPPED,
            buffer: &'a mut [u8],
            started: bool,
        }

        impl Drop for PendingRead<'_> {
            fn drop(&mut self) {
                // SAFETY: Borrowed request storage and pipe remain alive, including during unwinding.
                unsafe {
                    if self.started {
                        let mut transferred = 0;
                        CancelIoEx(self.handle, self.overlapped);
                        GetOverlappedResult(self.handle, self.overlapped, &mut transferred, 1);
                    }
                    CloseHandle(self.event);
                }
            }
        }

        let mut pipe = Issue180Pipe::connect();
        // SAFETY: This unnamed event has no borrowed pointers and is owned locally.
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        assert!(!event.is_null());
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut buffer = [0; 2];
        let mut request = PendingRead {
            handle: pipe.client(),
            event,
            overlapped: &mut overlapped,
            buffer: &mut buffer,
            started: false,
        };
        let mut transferred = 0;
        // SAFETY: The guard retains request storage and drains before any assertion can unwind.
        let started = unsafe {
            ReadFile(
                request.handle,
                request.buffer.as_mut_ptr(),
                2,
                &mut transferred,
                request.overlapped,
            )
        };
        // SAFETY: Capture the just-issued request's status before another Win32 call.
        let code = unsafe { GetLastError() };
        request.started = started != 0 || code == ERROR_IO_PENDING || code == ERROR_MORE_DATA;
        assert_eq!(started, 0);
        assert_eq!(code, ERROR_IO_PENDING);
        pipe.server.write_all(b"long message").unwrap();
        // SAFETY: The guard retains all handles and request storage for the completion query.
        let result = unsafe {
            super::super::overlapped_io::finish_overlapped(request.handle, request.overlapped, 5000)
        };
        assert_eq!(
            result.unwrap_err().raw_os_error(),
            Some(ERROR_MORE_DATA as i32)
        );
        // SAFETY: The helper has ended the request; all storage remains retained by the guard.
        let completed =
            unsafe { GetOverlappedResult(request.handle, request.overlapped, &mut transferred, 0) };
        // SAFETY: Capture the failed completion's status immediately.
        let code = unsafe { GetLastError() };
        assert_eq!(completed, 0);
        assert_eq!(code, ERROR_MORE_DATA);
    }
    #[test]
    fn scope_uses_everything_character_entities_for_space_parentheses_and_operators() {
        assert_eq!(
            compose_search(Some(Path::new(r"D:\My Assets (A)!|")), "*.blend", true),
            r"<ancestor:D:\My#32:Assets#32:#40:A#41:#33:#124:> *.blend"
        );
        assert_eq!(
            compose_search(
                Some(Path::new(r"\\LiuYanghomeNAS\Multimedia")),
                "*.mkv",
                true
            ),
            r"<ancestor:\\LiuYanghomeNAS\Multimedia> *.mkv"
        );
    }
    #[test]
    fn global_is_unchanged() {
        assert_eq!(
            compose_search(None, "  *.blend size:>100mb  ", true),
            "*.blend size:>100mb"
        )
    }
    #[test]
    fn current_folder_scope_uses_parent_instead_of_ancestor() {
        assert_eq!(
            compose_search(Some(Path::new(r"D:\Assets")), "*.blend", false),
            r"<parent:D:\Assets> *.blend"
        );
    }
    #[test]
    fn type_filter_wraps_the_complete_scoped_advanced_query() {
        let scope = Some(Path::new(r"D:\My Assets (A)!|"));
        assert_eq!(
            compose_typed_search(scope, "*.md size:>1kb", EverythingItemKind::Files, true),
            r"file: <<ancestor:D:\My#32:Assets#32:#40:A#41:#33:#124:> *.md size:>1kb>"
        );
        assert_eq!(
            compose_typed_search(None, ".md", EverythingItemKind::Folders, true),
            "folder: <.md>"
        );
    }
    #[test]
    fn everything3_pipe_name_includes_only_the_configured_instance() {
        let unnamed = everything3_pipe_name("");
        let named = everything3_pipe_name("1.5a");
        assert_eq!(
            String::from_utf16_lossy(&unnamed[..unnamed.len() - 1]),
            r"\\.\PIPE\Everything IPC"
        );
        assert_eq!(
            String::from_utf16_lossy(&named[..named.len() - 1]),
            r"\\.\PIPE\Everything IPC (1.5a)"
        );
    }

    #[test]
    fn folder_size_path_normalization_preserves_utf8_and_trims_only_trailing_separators() {
        assert_eq!(
            normalize_folder_size_path(Path::new(r"F:/资料/零字节/")).unwrap(),
            "F:\\资料\\零字节".as_bytes()
        );
        assert_eq!(
            normalize_folder_size_path(Path::new(r"C:\")).unwrap(),
            r"C:\".as_bytes()
        );
        assert_eq!(
            normalize_folder_size_path(Path::new(r"\\?\F:\资料")).unwrap(),
            r"F:\资料".as_bytes()
        );
        assert_eq!(
            normalize_folder_size_path(Path::new(r"\\?\UNC\server\共享")).unwrap(),
            r"\\server\共享".as_bytes()
        );
    }

    #[test]
    fn unc_paths_are_network_without_touching_the_share() {
        assert!(is_network_path(Path::new(r"\\server\share\folder")));
        assert!(!is_network_path(Path::new(r"F:\local\folder")));
    }

    #[test]
    fn folder_size_response_values_distinguish_zero_and_missing_index() {
        assert_eq!(
            decode_folder_size_value(0),
            EverythingFolderSize::Indexed(0)
        );
        assert_eq!(
            decode_folder_size_value(EVERYTHING3_UINT64_MAX),
            EverythingFolderSize::NotIndexed
        );
    }
    #[test]
    fn named_class() {
        assert_eq!(
            instance_class("1.5a"),
            "EVERYTHING_TASKBAR_NOTIFICATION_(1.5a)"
        )
    }
    #[test]
    fn query2_header_carries_stable_offset_and_sort_type() {
        let encoded = encode_query(
            123usize as HWND,
            ".md",
            256,
            256,
            REQ_FULL,
            EverythingSort::ModifiedDescending.ipc(),
        );
        assert_eq!(get32(&encoded, 12).unwrap(), 256);
        assert_eq!(get32(&encoded, 16).unwrap(), 256);
        assert_eq!(get32(&encoded, 24).unwrap(), 14);
    }
    #[test]
    fn query2_created_time_uses_official_request_and_sort_values() {
        let encoded = encode_query(
            123usize as HWND,
            ".md",
            0,
            16,
            REQ_FULL | REQ_CREATED,
            EverythingSort::CreatedDescending.ipc(),
        );
        assert_eq!(get32(&encoded, 20).unwrap(), REQ_FULL | 0x20);
        assert_eq!(get32(&encoded, 24).unwrap(), 12);
    }

    #[test]
    fn issue_194_search_preserves_custom_directory_attributes() {
        for attributes in [0x10_u32, 0x11, 0x14, 0x410] {
            let full = wide(r"C:\data\folder");
            let table_end = LIST_HEADER + ITEM_SIZE;
            let mut bytes = vec![0_u8; table_end];
            put32(&mut bytes, 0, 1);
            put32(&mut bytes, 4, 1);
            put32(&mut bytes, 12, REQ_FULL | REQ_ATTRIBUTES);
            put32(&mut bytes, LIST_HEADER + 4, table_end as u32);
            bytes.extend_from_slice(&((full.len() - 1) as u32).to_le_bytes());
            for unit in full {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            bytes.extend_from_slice(&attributes.to_le_bytes());
            let page = parse_results(&bytes).unwrap();
            assert!(page.items[0].is_directory);
            assert_eq!(page.items[0].icon_requires_path, attributes != 0x10);
        }
    }

    #[test]
    fn query2_parser_reads_created_before_modified() {
        let created_ticks = 116_444_736_000_000_000_u64 + 10_000_000;
        let modified_ticks = created_ticks + 10_000_000;
        let full = wide(r"C:\data\asset.txt");
        let full_len = (full.len() - 1) as u32;
        let table_end = LIST_HEADER + ITEM_SIZE;
        let mut bytes = vec![0_u8; table_end];
        put32(&mut bytes, 0, 1);
        put32(&mut bytes, 4, 1);
        put32(&mut bytes, 12, REQ_FULL | REQ_CREATED | REQ_MODIFIED);
        put32(&mut bytes, LIST_HEADER + 4, table_end as u32);
        bytes.extend_from_slice(&full_len.to_le_bytes());
        for unit in full {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&created_ticks.to_le_bytes());
        bytes.extend_from_slice(&modified_ticks.to_le_bytes());

        let page = parse_results(&bytes).unwrap();
        let item = &page.items[0];
        assert_eq!(item.created, Some(UNIX_EPOCH + Duration::from_secs(1)));
        assert_eq!(item.modified, Some(UNIX_EPOCH + Duration::from_secs(2)));
    }
    #[test]
    fn highlighted_name_parser_preserves_compact_text_and_literal_stars() {
        let cases = [
            (
                "*高级*功能计划.md",
                vec![("高级", true), ("功能计划.md", false)],
            ),
            (
                "_*high*_*level*.md",
                vec![
                    ("_", false),
                    ("high", true),
                    ("_", false),
                    ("level", true),
                    (".md", false),
                ],
            ),
            (
                "asset*.blend*1",
                vec![("asset", false), (".blend", true), ("1", false)],
            ),
            (
                "guide*.md*~",
                vec![("guide", false), (".md", true), ("~", false)],
            ),
            ("star**file*.md*", vec![("star*file", false), (".md", true)]),
        ];
        for (marked, expected) in cases {
            let actual = parse_highlighted_name(marked)
                .into_iter()
                .map(|segment| (segment.text, segment.highlighted))
                .collect::<Vec<_>>();
            assert_eq!(
                actual,
                expected
                    .into_iter()
                    .map(|(text, highlighted)| (text.to_owned(), highlighted))
                    .collect::<Vec<_>>(),
                "{marked}"
            );
        }
    }
    #[test]
    fn unicode_query_encoding() {
        let b = encode_query(123usize as HWND, "中文 😀", 2, 10, REQ_FULL, 1);
        assert_eq!(get32(&b, 0).unwrap(), 123);
        let u = b[HEADER..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| u16::from_le_bytes([x[0], x[1]]))
            .take_while(|x| *x != 0)
            .collect::<Vec<_>>();
        assert_eq!(String::from_utf16(&u).unwrap(), "中文 😀")
    }
    #[test]
    #[ignore = "requires running Everything 1.5a"]
    fn live_search_and_folder_size() {
        let p = PathBuf::from(r"C:\Program Files\Everything 1.5a\Everything64.exe");
        assert!(
            p.is_file(),
            "Everything 1.5a executable missing: {}",
            p.display()
        );
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf();
        let c = EverythingClient::new(PlatformEverythingConfig {
            executable_path: p.clone(),
            instance_name: "1.5a".into(),
            allow_start: false,
        })
        .unwrap();
        let page = c
            .search(
                &EverythingSearchRequest::new("Everything64.exe", None),
                Duration::from_secs(3),
            )
            .unwrap();

        assert!(page.items.iter().any(|item| item.path == p));
        assert!(repo_root.is_dir(), "workspace root is missing");
        let folder_size = c.folder_size(&repo_root, Duration::from_secs(3)).unwrap();
        assert!(
            matches!(folder_size, EverythingFolderSize::Indexed(size) if size > 0),
            "Everything3 folder-size IPC did not return an indexed positive size: {folder_size:?}"
        );
        println!(
            "everything3_sample={} result={folder_size:?}",
            repo_root.display()
        );
        assert!(
            c.folder_size(&repo_root, Duration::from_secs(3)).is_ok(),
            "the reusable Everything3 pipe failed on its second query"
        );

        let empty = repo_root
            .join("artifacts")
            .join("state")
            .join(format!("everything-empty-{}", std::process::id()));
        std::fs::create_dir_all(&empty).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let empty_size = loop {
            let result = c.folder_size(&empty, Duration::from_secs(1)).unwrap();
            if result == EverythingFolderSize::Indexed(0) || std::time::Instant::now() >= deadline {
                break result;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        std::fs::remove_dir(&empty).unwrap();
        assert_eq!(empty_size, EverythingFolderSize::Indexed(0));
        println!("everything3_empty_sample=temporary result={empty_size:?}");
    }
    #[test]
    #[ignore = "requires running Everything 1.5a"]
    fn live_scoped_markdown_search_matches_the_indexed_docs_directory() {
        let executable = PathBuf::from(r"C:\Program Files\Everything 1.5a\Everything64.exe");
        assert!(
            executable.is_file(),
            "Everything 1.5a executable missing: {}",
            executable.display()
        );
        let docs = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .join("docs");
        assert!(docs.is_dir(), "docs directory missing: {}", docs.display());
        let mut expected_md_count = 0_u32;
        let mut pending = vec![docs.clone()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else if path.extension().is_some_and(|ext| ext == "md") {
                    expected_md_count += 1;
                }
            }
        }
        assert!(
            expected_md_count > 0,
            "docs directory has no markdown files"
        );
        let client = EverythingClient::new(PlatformEverythingConfig {
            executable_path: executable,
            instance_name: "1.5a".into(),
            allow_start: false,
        })
        .unwrap();
        for query in [".md", "*.md"] {
            let page = client
                .search(
                    &EverythingSearchRequest::new(query, Some(docs.clone())),
                    Duration::from_secs(3),
                )
                .unwrap();
            assert!(
                page.total >= expected_md_count,
                "{query} returned only {} items (expected at least {expected_md_count})",
                page.total
            );
            assert!(!page.items.is_empty(), "{query} returned no first page");
            assert!(page.items.iter().all(|item| item.path.starts_with(&docs)));
        }
    }
    #[test]
    #[ignore = "requires running Everything 1.5a"]
    fn live_status() {
        let p = PathBuf::from(r"C:\Program Files\Everything 1.5a\Everything64.exe");
        assert!(
            p.is_file(),
            "Everything 1.5a executable missing: {}",
            p.display()
        );
        let c = EverythingClient::new(PlatformEverythingConfig {
            executable_path: p,
            instance_name: "1.5a".into(),
            allow_start: false,
        })
        .unwrap();
        let s = c.status(Duration::from_secs(2)).unwrap();
        assert!(s.version.minor >= 5);
        assert!(s.database_loaded)
    }
}
