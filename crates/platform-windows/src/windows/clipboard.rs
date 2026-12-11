use std::{
    ffi::OsString,
    io,
    mem::{ManuallyDrop, size_of},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr,
    sync::{OnceLock, mpsc},
    thread,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{DATA_S_SAMEFORMATETC, DV_E_FORMATETC, E_NOTIMPL, OLE_E_ADVISENOTSUPPORTED},
        System::{
            Com::{
                DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject,
                IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0,
                TYMED_HGLOBAL,
            },
            DataExchange::{
                AddClipboardFormatListener, CloseClipboard, EmptyClipboard,
                GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW,
                RemoveClipboardFormatListener,
            },
            Memory::{
                GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
            },
            Ole::{OleFlushClipboard, OleGetClipboard, OleSetClipboard, ReleaseStgMedium},
        },
        UI::{
            Shell::{DROPFILES, DragQueryFileW, HDROP, SHCreateStdEnumFmtEtc},
            WindowsAndMessaging::{
                CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
                GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, HWND_MESSAGE, MSG, PostMessageW,
                PostQuitMessage, RegisterClassExW, SetWindowLongPtrW, TranslateMessage,
                WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_NCCREATE,
                WM_NCDESTROY, WNDCLASSEXW,
            },
        },
    },
    core::{Error as WindowsError, HRESULT, PCWSTR, implement},
};
use windows_sys::Win32::Foundation::GlobalFree;

const CF_DIB: u16 = 8;
const CF_HDROP: u16 = 15;
const CF_UNICODETEXT: u16 = 13;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;
const CLIPBOARD_RETRIES: usize = 8;
const LISTENER_CLASS: &str = "AsterFiles_Clipboard_Listener";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardSmartPayload {
    Files(ClipboardFileList),
    ImagePng(Vec<u8>),
    ImageBmp(Vec<u8>),
    Text(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipboardProbe {
    pub files: Option<ClipboardFileList>,
    pub has_image: bool,
    pub text_preview: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardOperation {
    Copy,
    Move,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardFileList {
    pub paths: Vec<PathBuf>,
    pub operation: ClipboardOperation,
}

pub fn sequence_number() -> u32 {
    // SAFETY: This query takes no pointers and does not require opening the clipboard.
    unsafe { GetClipboardSequenceNumber() }
}

pub struct ClipboardListener {
    hwnd: isize,
    thread: Option<thread::JoinHandle<()>>,
}

impl ClipboardListener {
    pub fn start() -> io::Result<(Self, mpsc::Receiver<u32>)> {
        let (event_sender, event_receiver) = mpsc::channel();
        let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
        let thread = thread::spawn(move || listener_thread(event_sender, ready_sender));
        let hwnd = match ready_receiver.recv() {
            Ok(Ok(hwnd)) => hwnd,
            Ok(Err(error)) => {
                let _ = thread.join();
                return Err(error);
            }
            Err(_) => {
                let _ = thread.join();
                return Err(io::Error::other(
                    "clipboard listener stopped during startup",
                ));
            }
        };
        Ok((
            Self {
                hwnd,
                thread: Some(thread),
            },
            event_receiver,
        ))
    }

    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if self.hwnd != 0 {
            let hwnd = windows::Win32::Foundation::HWND(self.hwnd as *mut _);
            // SAFETY: The listener owns this message-only window until its thread handles WM_CLOSE; no pointers are posted.
            let _ = unsafe {
                PostMessageW(
                    Some(hwnd),
                    WM_CLOSE,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                )
            };
            self.hwnd = 0;
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ClipboardListener {
    fn drop(&mut self) {
        self.stop();
    }
}

fn listener_thread(
    event_sender: mpsc::Sender<u32>,
    ready_sender: mpsc::SyncSender<io::Result<isize>>,
) {
    let class = listener_class();
    if class == 0 {
        let _ = ready_sender.send(Err(io::Error::last_os_error()));
        return;
    }
    let sender = Box::new(event_sender);
    let sender_pointer = Box::into_raw(sender);
    let class_name = wide(LISTENER_CLASS);
    // SAFETY: The class is registered, class_name stays NUL-terminated through creation, and the boxed sender becomes window userdata.
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            windows::core::PCWSTR(class_name.as_ptr()),
            windows::core::PCWSTR::null(),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            Some(sender_pointer.cast()),
        )
    };
    let Ok(window) = window else {
        // SAFETY: Creation failed without transferring the boxed sender to a live listener window.
        unsafe { drop(Box::from_raw(sender_pointer)) };
        let _ = ready_sender.send(Err(io::Error::last_os_error()));
        return;
    };
    // SAFETY: window was created on this thread and remains alive until its WM_CLOSE handler destroys it.
    if let Err(error) = unsafe { AddClipboardFormatListener(window) } {
        // SAFETY: This thread owns the just-created window; destruction releases its sender in WM_NCDESTROY.
        let _ = unsafe { DestroyWindow(window) };
        let _ = ready_sender.send(Err(windows_error(error)));
        return;
    }
    let _ = ready_sender.send(Ok(window.0 as isize));
    // SAFETY: The live window owns the boxed sender; MSG is writable and all messages are dispatched on its creating thread.
    unsafe {
        let sender = GetWindowLongPtrW(window, GWLP_USERDATA) as *const mpsc::Sender<u32>;
        if !sender.is_null() {
            let _ = (*sender).send(sequence_number());
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn listener_class() -> u16 {
    static CLASS: OnceLock<u16> = OnceLock::new();
    *CLASS.get_or_init(|| {
        let class_name = wide(LISTENER_CLASS);
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(listener_window_proc),
            lpszClassName: windows::core::PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // SAFETY: class has the required size, a system-ABI callback, and a NUL-terminated class name alive through registration.
        unsafe { RegisterClassExW(&class) }
    })
}

unsafe extern "system" fn listener_window_proc(
    window: windows::Win32::Foundation::HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    if message == WM_NCCREATE {
        // SAFETY: Windows supplies a valid CREATESTRUCTW pointer only for WM_NCCREATE, which is checked above.
        let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        // SAFETY: The creating thread stores the sender pointer supplied by listener_thread without dereferencing it.
        unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize) };
        return windows::Win32::Foundation::LRESULT(1);
    }
    // SAFETY: Windows invokes this callback with its window; userdata is either unset or the sender installed at WM_NCCREATE.
    let sender = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) as *mut mpsc::Sender<u32> };
    match message {
        WM_CLIPBOARDUPDATE if !sender.is_null() => {
            // SAFETY: The nonnull userdata still owns its sender until this thread processes WM_NCDESTROY.
            let _ = unsafe { (*sender).send(sequence_number()) };
            windows::Win32::Foundation::LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: WM_CLOSE runs on the listener window thread before that window is destroyed.
            let _ = unsafe { RemoveClipboardFormatListener(window) };
            // SAFETY: This callback is executing on the thread that owns the listener window.
            let _ = unsafe { DestroyWindow(window) };
            windows::Win32::Foundation::LRESULT(0)
        }
        WM_NCDESTROY => {
            if !sender.is_null() {
                // SAFETY: WM_NCDESTROY runs once; clearing userdata prevents another access before reclaiming the original Box.
                unsafe {
                    SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                    drop(Box::from_raw(sender));
                }
            }
            // SAFETY: The listener callback posts quit only to its own message-loop thread.
            unsafe { PostQuitMessage(0) };
            windows::Win32::Foundation::LRESULT(0)
        }
        // SAFETY: Unconsumed message arguments are forwarded unchanged to the system window procedure.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

pub fn write_file_list(paths: &[PathBuf], operation: ClipboardOperation) -> io::Result<()> {
    if paths.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "clipboard file list is empty",
        ));
    }

    let _ole = OleApartment::initialize()?;
    let effect = match operation {
        ClipboardOperation::Copy => DROPEFFECT_COPY,
        ClipboardOperation::Move => DROPEFFECT_MOVE,
    };
    let data_object = IDataObject::from(ClipboardDataObject {
        formats: vec![
            (CF_HDROP, encode_dropfiles(paths)?),
            (
                preferred_drop_effect_format()?,
                effect.to_ne_bytes().to_vec(),
            ),
        ],
    });

    // SAFETY: The local OLE apartment and data object outlive both clipboard calls; flushing materializes the offered bytes.
    retry_clipboard(|| unsafe {
        OleSetClipboard(&data_object)?;
        OleFlushClipboard()
    })
}

pub fn cancel_file_cut_if_current(
    expected_sequence: u32,
    expected_paths: &[PathBuf],
) -> io::Result<(u32, Option<ClipboardFileList>)> {
    let _ole = OleApartment::initialize()?;
    let snapshot = read_file_list_from_current()?;
    if sequence_number() == expected_sequence
        && snapshot.as_ref().is_some_and(|clipboard| {
            clipboard.operation == ClipboardOperation::Move && clipboard.paths == expected_paths
        })
    {
        let _ = clear_clipboard_if_sequence(expected_sequence)?;
    }
    read_stable_file_list_snapshot()
}

fn read_stable_file_list_snapshot() -> io::Result<(u32, Option<ClipboardFileList>)> {
    for _ in 0..CLIPBOARD_RETRIES {
        let before = sequence_number();
        let snapshot = read_file_list_from_current()?;
        let after = sequence_number();
        if before == after {
            return Ok((after, snapshot));
        }
    }
    Err(io::Error::other(
        "clipboard changed while reading cancellation result",
    ))
}

fn clear_clipboard_if_sequence(expected_sequence: u32) -> io::Result<bool> {
    let mut last_error = None;
    for attempt in 0..CLIPBOARD_RETRIES {
        // SAFETY: No window pointer is supplied; a successful call grants this thread clipboard access until CloseClipboard.
        match unsafe { OpenClipboard(None) } {
            Ok(()) => {
                let matches = sequence_number() == expected_sequence;
                let result = if matches {
                    // SAFETY: OpenClipboard succeeded on this thread and the sequence still matches the cut snapshot.
                    unsafe { EmptyClipboard() }.map(|()| true)
                } else {
                    Ok(false)
                };
                // SAFETY: This thread owns the successful OpenClipboard call and closes it exactly once on this path.
                let close_result = unsafe { CloseClipboard() };
                return result
                    .and_then(|cleared| close_result.map(|()| cleared))
                    .map_err(windows_error);
            }
            Err(error) => last_error = Some(error),
        }
        if attempt + 1 < CLIPBOARD_RETRIES {
            thread::sleep(Duration::from_millis(5 * (attempt as u64 + 1)));
        }
    }
    Err(windows_error(last_error.expect("clipboard retry must run")))
}

pub fn write_text(value: &std::ffi::OsStr) -> io::Result<()> {
    let _ole = OleApartment::initialize()?;
    let bytes = encode_unicode_text(value);
    let data_object = IDataObject::from(ClipboardDataObject {
        formats: vec![(CF_UNICODETEXT, bytes)],
    });
    // SAFETY: The initialized OLE apartment and owned text data object remain alive until both calls finish.
    retry_clipboard(|| unsafe {
        OleSetClipboard(&data_object)?;
        OleFlushClipboard()
    })
}

fn encode_unicode_text(value: &std::ffi::OsStr) -> Vec<u8> {
    let mut bytes = Vec::new();
    for unit in value.encode_wide().chain(std::iter::once(0)) {
        bytes.extend_from_slice(&unit.to_ne_bytes());
    }
    bytes
}

pub fn read_file_list() -> io::Result<Option<ClipboardFileList>> {
    let _ole = OleApartment::initialize()?;
    read_file_list_from_current()
}

pub fn read_smart_paste() -> io::Result<Option<ClipboardSmartPayload>> {
    let _ole = OleApartment::initialize()?;
    let data_object = retry_get_clipboard().map_err(windows_error)?;
    if let Some(files) = read_file_list_from_object(&data_object)? {
        return Ok(Some(ClipboardSmartPayload::Files(files)));
    }
    if let Ok(png_format) = png_clipboard_format()
        && let Some(bytes) = read_hglobal_bytes(&data_object, png_format)
        && !bytes.is_empty()
    {
        return Ok(Some(ClipboardSmartPayload::ImagePng(bytes)));
    }
    if let Some(dib) = read_hglobal_bytes(&data_object, CF_DIB)
        && let Some(bmp) = dib_to_bmp(&dib)
    {
        return Ok(Some(ClipboardSmartPayload::ImageBmp(bmp)));
    }
    if let Some(text) = read_unicode_text_from_object(&data_object, None)
        && !text.trim().is_empty()
    {
        return Ok(Some(ClipboardSmartPayload::Text(text)));
    }
    Ok(None)
}

pub fn read_clipboard_probe() -> io::Result<ClipboardProbe> {
    let _ole = OleApartment::initialize()?;
    let data_object = retry_get_clipboard().map_err(windows_error)?;
    let files = read_file_list_from_object(&data_object)?;
    if files.is_some() {
        return Ok(ClipboardProbe {
            files,
            has_image: false,
            text_preview: None,
        });
    }
    let has_png = png_clipboard_format().is_ok_and(|fmt| {
        let etc = format_etc(fmt);
        // SAFETY: data_object is alive and etc is initialized for PNG format probe.
        unsafe { data_object.QueryGetData(&etc) }.is_ok()
    });
    let dib_etc = format_etc(CF_DIB);
    // SAFETY: data_object is alive and dib_etc is initialized for CF_DIB probe.
    let has_dib = unsafe { data_object.QueryGetData(&dib_etc) }.is_ok();
    let text_preview = read_unicode_text_from_object(&data_object, Some(512))
        .filter(|value| !value.trim().is_empty());
    Ok(ClipboardProbe {
        files: None,
        has_image: has_png || has_dib,
        text_preview,
    })
}

pub fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if header_size < 40 || header_size > dib.len() {
        return None;
    }
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let clr_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);
    let palette_entries = if clr_used > 0 {
        clr_used as usize
    } else if bit_count <= 8 {
        1_usize << bit_count
    } else {
        0
    };
    // BI_BITFIELDS (3) with 40-byte BITMAPINFOHEADER stores 3 extra DWORD color masks right after header.
    let bitfields_bytes = if header_size == 40 && compression == 3 {
        12
    } else {
        0
    };
    let pixel_offset = 14_usize
        .checked_add(header_size)?
        .checked_add(bitfields_bytes)?
        .checked_add(palette_entries.checked_mul(4)?)?;
    let file_size = 14_usize.checked_add(dib.len())?;
    let file_size_u32 = u32::try_from(file_size).ok()?;
    let pixel_offset_u32 = u32::try_from(pixel_offset).ok()?;

    let mut bmp = Vec::with_capacity(file_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size_u32.to_le_bytes());
    bmp.extend_from_slice(&0_u32.to_le_bytes());
    bmp.extend_from_slice(&pixel_offset_u32.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

fn png_clipboard_format() -> io::Result<u16> {
    let name = "PNG\0".encode_utf16().collect::<Vec<_>>();
    // SAFETY: name is NUL-terminated UTF-16 and lives through RegisterClipboardFormatW.
    let format = unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) };
    if format == 0 {
        Err(io::Error::last_os_error())
    } else {
        u16::try_from(format).map_err(|_| io::Error::last_os_error())
    }
}

fn read_hglobal_bytes(data_object: &IDataObject, format_id: u16) -> Option<Vec<u8>> {
    let format = format_etc(format_id);
    // SAFETY: data_object is alive and format is initialized for TYMED_HGLOBAL.
    if unsafe { data_object.QueryGetData(&format) }.is_err() {
        return None;
    }
    // SAFETY: data_object is alive and returned STGMEDIUM is guarded immediately.
    let medium = unsafe { data_object.GetData(&format) }.ok()?;
    let medium = StgMediumGuard::new(medium);
    if medium.medium().tymed != TYMED_HGLOBAL.0 as u32 {
        return None;
    }
    // SAFETY: tymed verified as TYMED_HGLOBAL; guard keeps allocation alive.
    let handle = unsafe { medium.medium().u.hGlobal };
    if handle.is_invalid() {
        return None;
    }
    // SAFETY: handle is valid and owned by StgMediumGuard.
    let size = unsafe { GlobalSize(handle) };
    if size == 0 {
        return None;
    }
    // SAFETY: handle is valid and size > 0; locked pointer stays valid until GlobalUnlock.
    let ptr = unsafe { GlobalLock(handle) }.cast::<u8>();
    if ptr.is_null() {
        return None;
    }
    // SAFETY: ptr is non-null and valid for `size` bytes while locked.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, size) }.to_vec();
    // SAFETY: balances successful GlobalLock above.
    let _ = unsafe { GlobalUnlock(handle) };
    Some(bytes)
}

fn read_unicode_text_from_object(
    data_object: &IDataObject,
    max_units: Option<usize>,
) -> Option<String> {
    let raw = read_hglobal_bytes(data_object, CF_UNICODETEXT)?;
    let unit_count = raw.len() / 2;
    let limit = max_units.map_or(unit_count, |cap| cap.min(unit_count));
    let mut units = Vec::with_capacity(limit);
    for chunk in raw.as_chunks::<2>().0.iter().take(limit) {
        let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    Some(String::from_utf16_lossy(&units))
}

fn read_file_list_from_current() -> io::Result<Option<ClipboardFileList>> {
    let data_object = retry_get_clipboard().map_err(windows_error)?;
    read_file_list_from_object(&data_object)
}

fn read_file_list_from_object(data_object: &IDataObject) -> io::Result<Option<ClipboardFileList>> {
    let drop_format = format_etc(CF_HDROP);
    // SAFETY: The OLE-owned data object is alive and drop_format is a fully initialized CF_HDROP request.
    if unsafe { data_object.QueryGetData(&drop_format) }.is_err() {
        return Ok(None);
    }
    // SAFETY: The live OLE object receives a borrowed initialized FORMATETC; the returned medium is immediately guarded.
    let drop_medium = unsafe { data_object.GetData(&drop_format) }.map_err(windows_error)?;
    let drop_medium = StgMediumGuard::new(drop_medium);
    let paths = read_dropfiles(drop_medium.medium())?;
    let operation = read_drop_effect(data_object).unwrap_or(ClipboardOperation::Copy);
    Ok(Some(ClipboardFileList { paths, operation }))
}

fn retry_clipboard(mut action: impl FnMut() -> windows::core::Result<()>) -> io::Result<()> {
    let mut last_error = None;
    for attempt in 0..CLIPBOARD_RETRIES {
        match action() {
            Ok(()) => return Ok(()),
            Err(error) => last_error = Some(error),
        }
        if attempt + 1 < CLIPBOARD_RETRIES {
            thread::sleep(Duration::from_millis(5 * (attempt as u64 + 1)));
        }
    }
    Err(windows_error(last_error.expect("clipboard retry must run")))
}

fn retry_get_clipboard() -> windows::core::Result<IDataObject> {
    let mut last_error = None;
    for attempt in 0..CLIPBOARD_RETRIES {
        // SAFETY: Callers keep OleApartment alive on this thread; successful calls return an owned COM interface.
        match unsafe { OleGetClipboard() } {
            Ok(data_object) => return Ok(data_object),
            Err(error) => last_error = Some(error),
        }
        if attempt + 1 < CLIPBOARD_RETRIES {
            thread::sleep(Duration::from_millis(5 * (attempt as u64 + 1)));
        }
    }
    Err(last_error.expect("clipboard retry must run"))
}

fn encode_dropfiles(paths: &[PathBuf]) -> io::Result<Vec<u8>> {
    let mut names = Vec::<u16>::new();
    for path in paths {
        validate_path(path)?;
        names.extend(path.as_os_str().encode_wide());
        names.push(0);
    }
    names.push(0);
    let header_size = size_of::<DROPFILES>();
    let mut bytes = vec![0_u8; header_size + names.len() * size_of::<u16>()];
    let header = DROPFILES {
        pFiles: header_size as u32,
        pt: Default::default(),
        fNC: false.into(),
        fWide: true.into(),
    };
    // SAFETY: bytes has room for the header and all UTF-16 units; both sources are separate live allocations.
    unsafe {
        ptr::copy_nonoverlapping(
            (&header as *const DROPFILES).cast::<u8>(),
            bytes.as_mut_ptr(),
            header_size,
        );
        ptr::copy_nonoverlapping(
            names.as_ptr().cast::<u8>(),
            bytes.as_mut_ptr().add(header_size),
            names.len() * size_of::<u16>(),
        );
    }
    Ok(bytes)
}

fn read_dropfiles(medium: &STGMEDIUM) -> io::Result<Vec<PathBuf>> {
    if medium.tymed != TYMED_HGLOBAL.0 as u32 {
        return Err(io::Error::other("clipboard file list is not HGLOBAL data"));
    }
    // SAFETY: The checked TYMED_HGLOBAL tag selects hGlobal; the surrounding guard retains ownership.
    let handle = unsafe { medium.u.hGlobal };
    // SAFETY: The noninvalid HGLOBAL remains owned by the medium while its allocation size is queried.
    if handle.is_invalid() || unsafe { GlobalSize(handle) } < size_of::<DROPFILES>() {
        return Err(io::Error::other("clipboard file list is malformed"));
    }
    let drop_handle = HDROP(handle.0);
    // SAFETY: The CF_HDROP medium owns this handle until all file queries finish.
    let count = unsafe { DragQueryFileW(drop_handle, u32::MAX, None) };
    let mut paths = Vec::with_capacity(count as usize);
    for index in 0..count {
        // SAFETY: index is below the file count reported for this still-owned CF_HDROP handle.
        let length = unsafe { DragQueryFileW(drop_handle, index, None) };
        let mut buffer = vec![0_u16; length as usize + 1];
        // SAFETY: buffer includes the queried UTF-16 length plus its terminator and remains writable during the call.
        let copied = unsafe { DragQueryFileW(drop_handle, index, Some(&mut buffer)) };
        if copied == 0 && length != 0 {
            return Err(io::Error::last_os_error());
        }
        paths.push(PathBuf::from(OsString::from_wide(
            &buffer[..copied as usize],
        )));
    }
    Ok(paths)
}

fn validate_path(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() || path.as_os_str().encode_wide().any(|unit| unit == 0) {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid clipboard path",
        ))
    } else {
        Ok(())
    }
}

fn preferred_drop_effect_format() -> io::Result<u16> {
    let name = "Preferred DropEffect\0".encode_utf16().collect::<Vec<_>>();
    // SAFETY: name contains a terminating NUL and remains allocated until registration returns.
    let format = unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) };
    if format == 0 {
        Err(io::Error::last_os_error())
    } else {
        u16::try_from(format).map_err(|_| io::Error::last_os_error())
    }
}

fn read_drop_effect(data_object: &IDataObject) -> Option<ClipboardOperation> {
    let format = format_etc(preferred_drop_effect_format().ok()?);
    // SAFETY: The live data object receives an initialized HGLOBAL format request; its result is immediately guarded.
    let medium = unsafe { data_object.GetData(&format) }.ok()?;
    let medium = StgMediumGuard::new(medium);
    if medium.medium().tymed != TYMED_HGLOBAL.0 as u32 {
        return None;
    }
    // SAFETY: The medium tag was checked as TYMED_HGLOBAL and its guard retains the allocation.
    let handle = unsafe { medium.medium().u.hGlobal };
    // SAFETY: The guarded noninvalid handle remains alive while checking that a u32 fits.
    if handle.is_invalid() || unsafe { GlobalSize(handle) } < size_of::<u32>() {
        return None;
    }
    // SAFETY: The guarded HGLOBAL has at least four bytes and stays owned while the lock is held.
    let pointer = unsafe { GlobalLock(handle) }.cast::<u32>();
    if pointer.is_null() {
        return None;
    }
    // SAFETY: GlobalLock returned nonnull storage of at least size_of::<u32>(); read_unaligned imposes no alignment requirement.
    let effect = unsafe { pointer.read_unaligned() };
    // SAFETY: This balances the successful GlobalLock after the effect value has been copied out.
    let _ = unsafe { GlobalUnlock(handle) };
    if effect & DROPEFFECT_MOVE != 0 {
        Some(ClipboardOperation::Move)
    } else {
        Some(ClipboardOperation::Copy)
    }
}

fn format_etc(format: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: format,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn allocate_medium(bytes: &[u8]) -> windows::core::Result<STGMEDIUM> {
    // SAFETY: The requested allocation size matches bytes.len(); ownership is transferred only after initialization.
    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) }?;
    // SAFETY: memory is the newly allocated movable HGLOBAL and has not been freed or transferred.
    let pointer = unsafe { GlobalLock(memory) }.cast::<u8>();
    if pointer.is_null() {
        // SAFETY: The failed lock left this allocation owned locally, so no STGMEDIUM will free it.
        unsafe { GlobalFree(memory.0 as _) };
        return Err(WindowsError::from_thread());
    }
    // SAFETY: The locked allocation has bytes.len() bytes and cannot overlap the borrowed source slice.
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len()) };
    // SAFETY: The successful lock is balanced after copying; the returned medium takes allocation ownership.
    let _ = unsafe { GlobalUnlock(memory) };
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: memory },
        pUnkForRelease: ManuallyDrop::new(None),
    })
}

use crate::windows::com::OleApartment;

fn windows_error(error: WindowsError) -> io::Error {
    io::Error::other(error.to_string())
}

struct StgMediumGuard(STGMEDIUM);

impl StgMediumGuard {
    fn new(medium: STGMEDIUM) -> Self {
        Self(medium)
    }

    fn medium(&self) -> &STGMEDIUM {
        &self.0
    }
}

impl Drop for StgMediumGuard {
    fn drop(&mut self) {
        // SAFETY: The guard uniquely owns this GetData result and releases it once after all borrowed reads finish.
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

#[implement(IDataObject)]
struct ClipboardDataObject {
    formats: Vec<(u16, Vec<u8>)>,
}

#[allow(non_snake_case)]
impl IDataObject_Impl for ClipboardDataObject_Impl {
    fn GetData(&self, format: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        // SAFETY: The COM caller supplies a readable FORMATETC for this call; null is rejected before borrowing.
        let format = unsafe { format.as_ref() }.ok_or_else(|| WindowsError::from(E_NOTIMPL))?;
        self.formats
            .iter()
            .find(|(id, _)| supports_format(format, *id))
            .map(|(_, bytes)| allocate_medium(bytes))
            .unwrap_or_else(|| Err(DV_E_FORMATETC.into()))
    }

    fn GetDataHere(
        &self,
        _format: *const FORMATETC,
        _medium: *mut STGMEDIUM,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        // SAFETY: The COM caller keeps the input FORMATETC valid for the call; null is handled without dereferencing.
        let Some(format) = (unsafe { format.as_ref() }) else {
            return DV_E_FORMATETC;
        };
        if self
            .formats
            .iter()
            .any(|(id, _)| supports_format(format, *id))
        {
            HRESULT(0)
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(&self, _input: *const FORMATETC, output: *mut FORMATETC) -> HRESULT {
        // SAFETY: The COM caller supplies writable output storage when nonnull; no reference escapes this callback.
        if let Some(output) = unsafe { output.as_mut() } {
            output.ptd = ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        _format: *const FORMATETC,
        _medium: *const STGMEDIUM,
        _release: windows::core::BOOL,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let formats = self
            .formats
            .iter()
            .map(|(id, _)| format_etc(*id))
            .collect::<Vec<_>>();
        // SAFETY: All FORMATETC entries have null target-device pointers; the enumerator copies the live input slice.
        unsafe { SHCreateStdEnumFmtEtc(&formats) }
    }

    fn DAdvise(
        &self,
        _format: *const FORMATETC,
        _flags: u32,
        _sink: windows::core::Ref<IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _connection: u32) -> windows::core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

fn supports_format(format: &FORMATETC, expected: u16) -> bool {
    format.cfFormat == expected
        && format.dwAspect == DVASPECT_CONTENT.0
        && format.lindex == -1
        && format.tymed & TYMED_HGLOBAL.0 as u32 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_reports_initial_sequence_and_shuts_down() {
        let (listener, notifications) = ClipboardListener::start().unwrap();
        let sequence = notifications.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(sequence, sequence_number());
        listener.shutdown();
        assert!(
            notifications
                .recv_timeout(Duration::from_millis(100))
                .is_err()
        );
    }

    #[test]
    fn dropfiles_preserves_windows_paths() {
        let paths = vec![
            PathBuf::from(r"C:\资料\一.txt"),
            PathBuf::from(r"\\server\share\two"),
        ];
        let bytes = encode_dropfiles(&paths).unwrap();
        // SAFETY: encode_dropfiles produced a complete DROPFILES header; read_unaligned handles the byte vector alignment.
        let header = unsafe { bytes.as_ptr().cast::<DROPFILES>().read_unaligned() };
        assert_eq!(header.pFiles as usize, size_of::<DROPFILES>());
        assert!(header.fWide.as_bool());
        assert!(bytes.ends_with(&[0, 0, 0, 0]));
    }

    #[test]
    fn data_object_formats_match_explorer_contract() {
        let effect_format = 0xC123;
        assert!(supports_format(&format_etc(CF_HDROP), CF_HDROP));
        assert!(supports_format(&format_etc(effect_format), effect_format));
        assert!(!supports_format(&format_etc(99), CF_HDROP));
    }

    #[test]
    fn unicode_text_uses_utf16_and_terminal_nul() {
        let bytes = encode_unicode_text(std::ffi::OsStr::new(r"\\服务器\共享"));
        assert!(bytes.ends_with(&[0, 0]));
        assert_eq!(bytes.len() % 2, 0);
        assert!(supports_format(&format_etc(CF_UNICODETEXT), CF_UNICODETEXT));
    }

    #[test]
    fn issue_208_dib_to_bmp_prepends_valid_file_header() {
        let mut dib = vec![0_u8; 40 + 4];
        dib[0..4].copy_from_slice(&40_u32.to_le_bytes()); // biSize
        dib[4..8].copy_from_slice(&1_i32.to_le_bytes()); // biWidth
        dib[8..12].copy_from_slice(&1_i32.to_le_bytes()); // biHeight
        dib[12..14].copy_from_slice(&1_u16.to_le_bytes()); // biPlanes
        dib[14..16].copy_from_slice(&32_u16.to_le_bytes()); // biBitCount
        let bmp = dib_to_bmp(&dib).expect("valid 32bpp DIB converts to BMP");
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(
            u32::from_le_bytes(bmp[2..6].try_into().unwrap()) as usize,
            14 + dib.len()
        );
        assert_eq!(u32::from_le_bytes(bmp[10..14].try_into().unwrap()), 54);
        assert_eq!(&bmp[14..], dib.as_slice());
        assert!(dib_to_bmp(&[0_u8; 10]).is_none());
    }
}
