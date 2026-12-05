use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use super::{
    Endpoint, Failure, RedirectReject, ResourcePath, copy_entry, create_directory,
    create_unique_directory, delete_entry, download_file, download_tree, list_children, move_entry,
    upload_file, upload_tree, validate_endpoint,
};
use asterfiles_domain::file_operations::ConflictAction;

struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct Server {
    port: u16,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve<F>(handler: F) -> (u16, Server)
where
    F: Fn(Request, TcpStream) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let shutdown = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&shutdown);
    let handler = Arc::new(handler);
    let handle = thread::spawn(move || {
        while !flag.load(Ordering::Acquire) {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            if flag.load(Ordering::Acquire) {
                break;
            }
            let handler = Arc::clone(&handler);
            thread::spawn(move || {
                if let Ok(request) = read_request(&stream) {
                    handler(request, stream);
                }
            });
        }
    });
    (
        port,
        Server {
            port,
            shutdown,
            handle: Some(handle),
        },
    )
}

fn read_request(mut stream: &TcpStream) -> std::io::Result<Request> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut bytes = Vec::new();
    let mut one = [0_u8; 1];
    while !bytes.ends_with(b"\r\n\r\n") && bytes.len() < 65_536 {
        if stream.read(&mut one)? == 0 {
            break;
        }
        bytes.push(one[0]);
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.split("\r\n");
    let mut request = lines.next().unwrap_or("").split_whitespace();
    let method = request.next().unwrap_or("").to_owned();
    let path = request.next().unwrap_or("").to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    // Closing with an unread body makes Windows reset the socket, which hides the status.
    let mut body = Vec::new();
    if let Some(length) = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
    {
        let mut remaining = length;
        let mut buffer = [0_u8; 4096];
        while remaining > 0 {
            let take = remaining.min(buffer.len());
            let count = stream.read(&mut buffer[..take])?;
            if count == 0 {
                break;
            }
            body.extend_from_slice(&buffer[..count]);
            remaining -= count;
        }
    } else if headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        loop {
            let mut size_line = Vec::new();
            while !size_line.ends_with(b"\r\n") {
                if stream.read(&mut one)? == 0 {
                    break;
                }
                size_line.push(one[0]);
            }
            let size_str = String::from_utf8_lossy(&size_line);
            let size = usize::from_str_radix(size_str.trim(), 16).unwrap_or(0);
            if size == 0 {
                let mut trailer = [0_u8; 2];
                let _ = stream.read_exact(&mut trailer);
                break;
            }
            let mut chunk = vec![0_u8; size];
            stream.read_exact(&mut chunk)?;
            body.extend_from_slice(&chunk);
            let mut crlf = [0_u8; 2];
            let _ = stream.read_exact(&mut crlf);
        }
    }
    Ok(Request {
        method,
        path,
        headers,
        body,
    })
}

fn endpoint(port: u16) -> Endpoint {
    validate_endpoint(
        "OpenList",
        false,
        "127.0.0.1",
        port,
        "/dav/mount",
        "reader",
        1,
    )
    .unwrap()
}

fn propfind_item(name: &str, directory: bool, size: Option<u64>) -> String {
    let kind = if directory {
        "<D:resourcetype><D:collection/></D:resourcetype>"
    } else {
        "<D:resourcetype/>"
    };
    let length = size
        .map(|size| format!("<D:getcontentlength>{size}</D:getcontentlength>"))
        .unwrap_or_default();
    format!(
        "<D:response><D:href>/dav/mount/{name}</D:href><D:propstat><D:prop>{kind}{length}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
    )
}

fn write_chunk(stream: &mut TcpStream, data: &str) {
    if write!(stream, "{:X}\r\n{data}\r\n", data.len()).is_ok() {
        let _ = stream.flush();
    }
}

#[test]
fn webdav_client_lists_before_the_body_ends_and_keeps_partial_failures() {
    let gate = Arc::new(AtomicBool::new(false));
    let released = Arc::clone(&gate);
    let (port, _server) = serve(move |_request, mut stream| {
        let mut body = String::from(r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:">"#);
        for index in 0..300 {
            body.push_str(&propfind_item(&format!("f{index}"), false, Some(1)));
        }
        write!(
            stream,
            "HTTP/1.1 207 Multi-Status\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n"
        )
        .unwrap();
        write_chunk(&mut stream, &body);
        thread::sleep(Duration::from_millis(400));
        released.store(true, Ordering::Release);
        let mut rest = String::new();
        for index in 300..400 {
            rest.push_str(&propfind_item(&format!("f{index}"), false, Some(1)));
        }
        rest.push_str("</D:multistatus>");
        write_chunk(&mut stream, &rest);
        write!(stream, "0\r\n\r\n").unwrap();
    });
    let mut early = false;
    let mut count = 0_usize;
    let finish = list_children(
        &endpoint(port),
        "secret",
        &ResourcePath::parse_root("/dav/mount").unwrap(),
        &Arc::new(AtomicBool::new(false)),
        &mut |items| {
            if !gate.load(Ordering::Acquire) {
                early = true;
            }
            count += items.len();
            Ok(())
        },
    )
    .unwrap();
    assert!(early, "first batch arrived before the server finished");
    assert_eq!(count, 400);
    assert!(finish.incomplete.is_none());

    let (port, _server) = serve(|_request, mut stream| {
        let xml = format!(
            r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:">{}<D:response><D:href>/dav/mount/hidden</D:href><D:propstat><D:status>HTTP/1.1 403 Forbidden</D:status></D:propstat></D:response></D:multistatus>"#,
            propfind_item("ok.txt", false, Some(2))
        );
        write!(
            stream,
            "HTTP/1.1 207 Multi-Status\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{xml}",
            xml.len()
        )
        .unwrap();
    });
    let mut names = Vec::new();
    let finish = list_children(
        &endpoint(port),
        "secret",
        &ResourcePath::parse_root("/dav/mount").unwrap(),
        &Arc::new(AtomicBool::new(false)),
        &mut |items| {
            names.extend(items.into_iter().map(|item| item.name));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(names, vec!["ok.txt".to_owned()]);
    assert!(finish.incomplete.is_some());
}

#[test]
fn webdav_client_cancels_a_hung_listing_and_backpressure_within_three_seconds() {
    let (port, _server) = serve(|_request, mut stream| {
        stream.set_nonblocking(true).unwrap();
        for _ in 0..30 {
            thread::sleep(Duration::from_millis(100));
            let mut probe = [0_u8; 1];
            match stream.read(&mut probe) {
                Ok(0) => break,
                Err(error) if error.kind() != std::io::ErrorKind::WouldBlock => break,
                _ => {}
            }
        }
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let started = Instant::now();
    let handle = thread::spawn(move || {
        list_children(
            &endpoint(port),
            "secret",
            &ResourcePath::parse_root("/dav/mount").unwrap(),
            &flag,
            &mut |_| Ok(()),
        )
    });
    thread::sleep(Duration::from_millis(100));
    cancel.store(true, Ordering::Release);
    let result = handle.join().unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(result, Err(Failure::Cancelled));

    let (port, _server) = serve(|_request, mut stream| {
        let xml = format!(
            r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:">{}</D:multistatus>"#,
            (0..300)
                .map(|index| propfind_item(&format!("f{index}"), false, Some(1)))
                .collect::<String>()
        );
        write!(
            stream,
            "HTTP/1.1 207 Multi-Status\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{xml}",
            xml.len()
        )
        .unwrap();
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let entered = Arc::new(AtomicBool::new(false));
    let entered_flag = Arc::clone(&entered);
    let cancel_from_waiter = Arc::clone(&cancel);
    thread::spawn(move || {
        while !entered_flag.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(10));
        }
        cancel_from_waiter.store(true, Ordering::Release);
    });
    let started = Instant::now();
    let result = list_children(
        &endpoint(port),
        "secret",
        &ResourcePath::parse_root("/dav/mount").unwrap(),
        &flag,
        &mut |_| {
            entered.store(true, Ordering::Release);
            while !cancel.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(10));
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "backpressure",
            ))
        },
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(result, Err(Failure::Cancelled));
}

#[test]
fn webdav_client_reports_http_errors_and_broken_xml_without_a_full_success() {
    for (status, line, expected) in [
        (401, "401 Unauthorized", Failure::Unauthorized),
        (403, "403 Forbidden", Failure::Forbidden),
        (404, "404 Not Found", Failure::NotFound),
        (429, "429 Too Many Requests", Failure::TooManyRequests),
        (500, "500 Server Error", Failure::Server(500)),
    ] {
        let (port, _server) = serve(move |_request, mut stream| {
            write!(
                stream,
                "HTTP/1.1 {line}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            )
            .unwrap();
        });
        let result = list_children(
            &endpoint(port),
            "secret",
            &ResourcePath::parse_root("/dav/mount").unwrap(),
            &Arc::new(AtomicBool::new(false)),
            &mut |_| Ok(()),
        );
        assert_eq!(result, Err(expected), "status {status}");
    }
    let (port, _server) = serve(|_request, mut stream| {
        let xml = br#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:"><D:response><D:href>/dav/mount/a</D:href><D:propstat><D:prop><D:resourcetype/></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response><broken"#;
        write!(
            stream,
            "HTTP/1.1 207 Multi-Status\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            xml.len()
        )
        .unwrap();
        stream.write_all(xml).unwrap();
    });
    let result = list_children(
        &endpoint(port),
        "secret",
        &ResourcePath::parse_root("/dav/mount").unwrap(),
        &Arc::new(AtomicBool::new(false)),
        &mut |_| Ok(()),
    );
    assert!(
        matches!(result, Err(Failure::Incomplete(_))),
        "broken xml returned {result:?}"
    );
}

#[test]
fn webdav_download_strips_authorization_on_cross_origin_redirects() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let origin_seen = Arc::clone(&seen);
    let direct_seen = Arc::clone(&seen);
    let direct = TcpListener::bind("127.0.0.1:0").unwrap();
    let direct_port = direct.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut stream, _) = direct.accept().unwrap();
        let request = read_request(&stream).unwrap();
        direct_seen
            .lock()
            .unwrap()
            .push(request.headers.get("authorization").cloned());
        let body = b"known-bytes";
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(body).unwrap();
    });
    let (port, _server) = serve(move |request, mut stream| {
        origin_seen
            .lock()
            .unwrap()
            .push(request.headers.get("authorization").cloned());
        write!(
            stream,
            "HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: http://127.0.0.1:{direct_port}/file?sig=secret-token\r\nContent-Length: 0\r\n\r\n"
        )
        .unwrap();
    });
    let root = std::env::temp_dir().join(format!("asterfiles-webdav-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let source = ResourcePath::parse_root("/dav/mount/known.bin").unwrap();
    let destination = root.join("known.bin");
    let finish = download_file(
        &endpoint(port),
        "secret",
        &source,
        &destination,
        &Arc::new(AtomicBool::new(false)),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(std::fs::read(&finish.path).unwrap(), b"known-bytes");
    assert!(finish.length_known);
    let headers = seen.lock().unwrap().clone();
    assert!(headers[0].as_deref().unwrap().starts_with("Basic "));
    assert!(headers[1].is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn webdav_download_rejects_loops_expired_links_conflicts_and_bad_names() {
    let (port, _server) = serve(|request, mut stream| {
        write!(
            stream,
            "HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: {}\r\nContent-Length: 0\r\n\r\n",
            request.path
        )
        .unwrap();
    });
    let root = std::env::temp_dir().join(format!("asterfiles-webdav-loop-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let destination = root.join("loop.bin");
    let result = download_file(
        &endpoint(port),
        "secret",
        &ResourcePath::parse_root("/dav/mount/loop.bin").unwrap(),
        &destination,
        &Arc::new(AtomicBool::new(false)),
        &mut |_, _| {},
    );
    assert!(matches!(result, Err(Failure::Redirect(_))));
    assert!(!destination.exists());

    let direct = TcpListener::bind("127.0.0.1:0").unwrap();
    let direct_port = direct.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut stream, _) = direct.accept().unwrap();
        let _ = read_request(&stream);
        write!(
            stream,
            "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
        )
        .unwrap();
    });
    let (port, _server) = serve(move |_request, mut stream| {
        write!(
            stream,
            "HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: http://127.0.0.1:{direct_port}/expired\r\nContent-Length: 0\r\n\r\n"
        )
        .unwrap();
    });
    let destination = root.join("expired.bin");
    let result = download_file(
        &endpoint(port),
        "secret",
        &ResourcePath::parse_root("/dav/mount/expired.bin").unwrap(),
        &destination,
        &Arc::new(AtomicBool::new(false)),
        &mut |_, _| {},
    );
    assert_eq!(result, Err(Failure::ExpiredLink));
    assert!(!destination.exists());

    let existing = root.join("exists.bin");
    std::fs::write(&existing, b"keep-me").unwrap();
    let result = download_file(
        &endpoint(port),
        "secret",
        &ResourcePath::parse_root("/dav/mount/exists.bin").unwrap(),
        &existing,
        &Arc::new(AtomicBool::new(false)),
        &mut |_, _| {},
    );
    assert_eq!(result, Err(Failure::Conflict));
    assert_eq!(std::fs::read(&existing).unwrap(), b"keep-me");
    let invalid = download_file(
        &endpoint(port),
        "secret",
        &ResourcePath::parse_root("/dav/mount/CON").unwrap(),
        &root.join("CON"),
        &Arc::new(AtomicBool::new(false)),
        &mut |_, _| {},
    );
    assert_eq!(invalid, Err(Failure::InvalidName));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn webdav_large_listing_reports_time_and_memory() {
    let gate = Arc::new(AtomicBool::new(false));
    let released = Arc::clone(&gate);
    let (port, _server) = serve(move |_request, mut stream| {
        write!(
            stream,
            "HTTP/1.1 207 Multi-Status\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n"
        )
        .unwrap();
        let mut first = String::from(r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:">"#);
        for index in 0..300 {
            first.push_str(&propfind_item(&format!("n{index}"), false, Some(1)));
        }
        write_chunk(&mut stream, &first);
        thread::sleep(Duration::from_millis(300));
        released.store(true, Ordering::Release);
        let mut rest = String::new();
        for index in 300..100_000 {
            rest.push_str(&propfind_item(&format!("n{index}"), false, Some(1)));
            if rest.len() > 1024 * 1024 {
                write_chunk(&mut stream, &rest);
                rest.clear();
            }
        }
        rest.push_str("</D:multistatus>");
        write_chunk(&mut stream, &rest);
        write!(stream, "0\r\n\r\n").unwrap();
    });
    let started = Instant::now();
    let early = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&early);
    let gate_for_client = Arc::clone(&gate);
    let mut count = 0_usize;
    let mut batches = 0_usize;
    list_children(
        &endpoint(port),
        "secret",
        &ResourcePath::parse_root("/dav/mount").unwrap(),
        &Arc::new(AtomicBool::new(false)),
        &mut |items| {
            if !gate_for_client.load(Ordering::Acquire) {
                flag.store(true, Ordering::Release);
            }
            count += items.len();
            batches += 1;
            Ok(())
        },
    )
    .unwrap();
    let elapsed_ms = started.elapsed().as_millis();
    let memory = working_set();
    assert!(early.load(Ordering::Acquire));
    assert_eq!(count, 100_000);
    let directory =
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("artifacts/state/webdav");
    std::fs::create_dir_all(&directory).unwrap();
    let body = format!(
        "{{\"entries\":{count},\"batches\":{batches},\"elapsed_ms\":{elapsed_ms},\"working_set_bytes\":{memory},\"first_batch_before_response_end\":true}}\n"
    );
    std::fs::write(directory.join("listing-100k.json"), body).unwrap();
    let log_dir =
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("artifacts/logs/webdav");
    std::fs::create_dir_all(&log_dir).unwrap();
    std::fs::write(
        log_dir.join("listing-100k.log"),
        format!(
            "entries={count} batches={batches} elapsed_ms={elapsed_ms} working_set_bytes={memory}\n"
        ),
    )
    .unwrap();
}

#[test]
fn webdav_directory_download_writes_children_and_leaves_other_files() {
    let (port, _server) = serve(|request, mut stream| {
        if request.method == "PROPFIND" {
            let item = propfind_item("folder/hello.txt", false, Some(10));
            let body = format!(
                r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:">{item}</D:multistatus>"#
            );
            write!(
                stream,
                "HTTP/1.1 207 Multi-Status\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        } else {
            let body = b"tree-bytes";
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        }
    });
    let root = std::env::temp_dir().join(format!("asterfiles-webdav-tree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let keeper = root.join("keep.txt");
    std::fs::write(&keeper, b"leave-me").unwrap();
    let finish = download_tree(
        &endpoint(port),
        "secret",
        &ResourcePath::parse_root("/dav/mount/folder").unwrap(),
        &root,
        &Arc::new(AtomicBool::new(false)),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        std::fs::read(finish.path.join("hello.txt")).unwrap(),
        b"tree-bytes"
    );
    assert_eq!(std::fs::read(&keeper).unwrap(), b"leave-me");
    let _ = std::fs::remove_dir_all(&root);
}

fn working_set() -> u64 {
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut Counters,
            cb: u32,
        ) -> i32;
    }
    let mut counters = Counters {
        cb: std::mem::size_of::<Counters>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    if ok == 0 {
        0
    } else {
        counters.working_set_size as u64
    }
}

#[derive(Default)]
struct MockDavState {
    files: HashMap<String, Vec<u8>>,
    dirs: std::collections::HashSet<String>,
    requests: Vec<(String, String)>,
    reject_copy: bool,
    reject_move: bool,
    reject_delete_temp: bool,
    case_insensitive: bool,
}

impl MockDavState {
    fn new() -> Self {
        let mut dirs = std::collections::HashSet::new();
        dirs.insert("/dav/mount".to_owned());
        Self {
            dirs,
            ..Default::default()
        }
    }

    fn normalize_key(&self, raw_path: &str) -> String {
        let parsed =
            ResourcePath::parse_href(raw_path, "127.0.0.1", 1, false, &ResourcePath::root())
                .map(|path| path.canonical())
                .unwrap_or_else(|_| raw_path.trim_end_matches('/').to_owned());
        if self.case_insensitive {
            parsed.to_ascii_lowercase()
        } else {
            parsed
        }
    }

    fn find_file(&self, path: &str) -> Option<(&String, &Vec<u8>)> {
        let needle = self.normalize_key(path);
        self.files
            .iter()
            .find(|(key, _)| self.normalize_key(key) == needle)
    }

    fn find_dir(&self, path: &str) -> Option<&String> {
        let needle = self.normalize_key(path);
        self.dirs
            .iter()
            .find(|key| self.normalize_key(key) == needle)
    }
}

fn start_mock_dav(state: Arc<Mutex<MockDavState>>) -> (u16, Server) {
    serve(move |request, mut stream| {
        let req_path = url::Url::parse(&format!("http://127.0.0.1{}", request.path))
            .map(|url| url.path().to_owned())
            .unwrap_or_else(|_| request.path.clone());
        let canonical =
            ResourcePath::parse_href(&req_path, "127.0.0.1", 1, false, &ResourcePath::root())
                .map(|p| p.canonical())
                .unwrap_or_else(|_| req_path.clone());
        let mut guard = state.lock().unwrap();
        guard
            .requests
            .push((request.method.clone(), canonical.clone()));
        match request.method.as_str() {
            "PROPFIND" => {
                if let Some((actual_path, bytes)) = guard.find_file(&canonical) {
                    let href = ResourcePath::parse_root(actual_path)
                        .unwrap()
                        .encode_url_path(false);
                    let xml = format!(
                        r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:"><D:response><D:href>{href}</D:href><D:propstat><D:prop><D:resourcetype/><D:getcontentlength>{}</D:getcontentlength></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>"#,
                        bytes.len()
                    );
                    let _ = write!(
                        stream,
                        "HTTP/1.1 207 Multi-Status\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{xml}",
                        xml.len()
                    );
                } else if let Some(actual_path) = guard.find_dir(&canonical) {
                    let href = ResourcePath::parse_root(actual_path)
                        .unwrap()
                        .encode_url_path(true);
                    let xml = format!(
                        r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:"><D:response><D:href>{href}</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>"#
                    );
                    let _ = write!(
                        stream,
                        "HTTP/1.1 207 Multi-Status\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{xml}",
                        xml.len()
                    );
                } else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                }
            }
            "MKCOL" => {
                if guard.find_dir(&canonical).is_some() || guard.find_file(&canonical).is_some() {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                } else {
                    let parent = ResourcePath::parse_root(&canonical)
                        .ok()
                        .and_then(|p| p.parent())
                        .map(|p| p.canonical())
                        .unwrap_or_else(|| "/".to_owned());
                    if guard.find_dir(&parent).is_none() {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 409 Conflict\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                        );
                    } else {
                        guard.dirs.insert(canonical);
                        let _ = write!(
                            stream,
                            "HTTP/1.1 201 Created\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                        );
                    }
                }
            }
            "PUT" => {
                guard.files.insert(canonical, request.body);
                let _ = write!(
                    stream,
                    "HTTP/1.1 201 Created\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                );
            }
            "MOVE" | "COPY" => {
                let is_copy = request.method == "COPY";
                if is_copy && guard.reject_copy {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                    return;
                }
                if !is_copy && guard.reject_move {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                    return;
                }
                let Some(dest_raw) = request.headers.get("destination").cloned() else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                    return;
                };
                let dest_url = url::Url::parse(&dest_raw).unwrap();
                let dest = ResourcePath::parse_href(
                    dest_url.path(),
                    "127.0.0.1",
                    1,
                    false,
                    &ResourcePath::root(),
                )
                .unwrap()
                .canonical();
                let overwrite = request
                    .headers
                    .get("overwrite")
                    .is_none_or(|v| v.eq_ignore_ascii_case("T"));
                let dest_exists =
                    guard.find_file(&dest).is_some() || guard.find_dir(&dest).is_some();
                let same_ci = guard.case_insensitive
                    && guard.normalize_key(&canonical) == guard.normalize_key(&dest);
                if dest_exists && !overwrite && !same_ci {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 412 Precondition Failed\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                    return;
                }
                if let Some((actual_src, bytes)) = guard
                    .find_file(&canonical)
                    .map(|(k, v)| (k.clone(), v.clone()))
                {
                    if !is_copy {
                        guard.files.remove(&actual_src);
                    }
                    if let Some((actual_dest, _)) =
                        guard.find_file(&dest).map(|(k, v)| (k.clone(), v.len()))
                    {
                        guard.files.remove(&actual_dest);
                    }
                    guard.files.insert(dest, bytes);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 201 Created\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                } else if let Some(actual_src) = guard.find_dir(&canonical).cloned() {
                    let prefix = format!("{actual_src}/");
                    let moved_dirs = guard
                        .dirs
                        .iter()
                        .filter(|d| *d == &actual_src || d.starts_with(&prefix))
                        .cloned()
                        .collect::<Vec<_>>();
                    let moved_files = guard
                        .files
                        .iter()
                        .filter(|(f, _)| f.starts_with(&prefix))
                        .map(|(f, b)| (f.clone(), b.clone()))
                        .collect::<Vec<_>>();
                    if !is_copy {
                        for d in &moved_dirs {
                            guard.dirs.remove(d);
                        }
                        for (f, _) in &moved_files {
                            guard.files.remove(f);
                        }
                    }
                    for d in moved_dirs {
                        let suffix = d.strip_prefix(&actual_src).unwrap_or("");
                        guard.dirs.insert(format!("{dest}{suffix}"));
                    }
                    for (f, b) in moved_files {
                        let suffix = f.strip_prefix(&actual_src).unwrap_or("");
                        guard.files.insert(format!("{dest}{suffix}"), b);
                    }
                    let _ = write!(
                        stream,
                        "HTTP/1.1 201 Created\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                } else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                }
            }
            "DELETE" => {
                if guard.reject_delete_temp && canonical.contains(".asterfiles-upload-") {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                    return;
                }
                if let Some((actual, _)) = guard
                    .find_file(&canonical)
                    .map(|(k, v)| (k.clone(), v.len()))
                {
                    guard.files.remove(&actual);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 204 No Content\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                } else if let Some(actual) = guard.find_dir(&canonical).cloned() {
                    let prefix = format!("{actual}/");
                    guard
                        .dirs
                        .retain(|d| d != &actual && !d.starts_with(&prefix));
                    guard.files.retain(|f, _| !f.starts_with(&prefix));
                    let _ = write!(
                        stream,
                        "HTTP/1.1 204 No Content\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                } else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                }
            }
            _ => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                );
            }
        }
    })
}

#[test]
fn webdav_write_operations_upload_mkcol_move_copy_and_delete() {
    let state = Arc::new(Mutex::new(MockDavState::new()));
    let (port, _server) = start_mock_dav(Arc::clone(&state));
    let endpoint = endpoint(port);
    let cancel = Arc::new(AtomicBool::new(false));
    let root_path = ResourcePath::parse_root("/dav/mount").unwrap();

    // 1. MKCOL with special chars and unique increment
    let dir = root_path.join_child("中文 a#b%c+d").unwrap();
    create_directory(&endpoint, "secret", &dir, &cancel).unwrap();
    assert_eq!(
        create_directory(&endpoint, "secret", &dir, &cancel),
        Err(Failure::Conflict)
    );
    let unique =
        create_unique_directory(&endpoint, "secret", &root_path, "新建文件夹", &cancel).unwrap();
    assert_eq!(unique.name(), Some("新建文件夹"));
    let unique2 =
        create_unique_directory(&endpoint, "secret", &root_path, "新建文件夹", &cancel).unwrap();
    assert_eq!(unique2.name(), Some("新建文件夹 (2)"));

    // 2. Upload file via temp PUT + MOVE (including Unicode & reserved chars)
    let local_root =
        std::env::temp_dir().join(format!("asterfiles-webdav-up-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&local_root);
    std::fs::create_dir_all(&local_root).unwrap();
    let local_file = local_root.join("报告 #1+2%3.bin");
    let payload = vec![0x5Au8; 600 * 1024];
    std::fs::write(&local_file, &payload).unwrap();
    let remote_file = dir.join_child("报告 #1+2%3.bin").unwrap();
    let mut recorded_temps = Vec::new();
    let mut progress_updates = Vec::new();
    let finish = upload_file(
        &endpoint,
        "secret",
        &local_file,
        &remote_file,
        false,
        &cancel,
        &mut |temp| recorded_temps.push(temp.canonical()),
        &mut |sent, total| progress_updates.push((sent, total)),
    )
    .unwrap();
    assert_eq!(finish.bytes, payload.len() as u64);
    assert_eq!(recorded_temps.len(), 1);
    assert!(recorded_temps[0].contains(".asterfiles-upload-"));
    assert_eq!(
        progress_updates.last().copied(),
        Some((payload.len() as u64, payload.len() as u64))
    );
    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.files.get(&remote_file.canonical()), Some(&payload));
        assert!(!guard.files.contains_key(&recorded_temps[0]));
        let put_pos = guard
            .requests
            .iter()
            .position(|(m, p)| m == "PUT" && p == &recorded_temps[0])
            .unwrap();
        let move_pos = guard
            .requests
            .iter()
            .position(|(m, p)| m == "MOVE" && p == &recorded_temps[0])
            .unwrap();
        assert!(put_pos < move_pos);
    }

    // Conflict does not overwrite by default
    assert_eq!(
        upload_file(
            &endpoint,
            "secret",
            &local_file,
            &remote_file,
            false,
            &cancel,
            &mut |_| {},
            &mut |_, _| {},
        ),
        Err(Failure::Conflict)
    );

    // Invalid Windows names rejected before touching server
    let bad_dest = dir.join_child("CON").unwrap();
    assert_eq!(
        upload_file(
            &endpoint,
            "secret",
            &local_file,
            &bad_dest,
            false,
            &cancel,
            &mut |_| {},
            &mut |_, _| {},
        ),
        Err(Failure::InvalidName)
    );

    // 3. Rename & Move (including case-only rename on case-insensitive server)
    let renamed = dir.join_child("renamed.bin").unwrap();
    move_entry(
        &endpoint,
        "secret",
        &remote_file,
        &renamed,
        false,
        false,
        &cancel,
    )
    .unwrap();
    assert!(
        state
            .lock()
            .unwrap()
            .files
            .contains_key(&renamed.canonical())
    );
    assert!(
        !state
            .lock()
            .unwrap()
            .files
            .contains_key(&remote_file.canonical())
    );
    // Self-containment rejected
    assert_eq!(
        move_entry(
            &endpoint,
            "secret",
            &dir,
            &dir.join_child("nested").unwrap(),
            true,
            false,
            &cancel
        ),
        Err(Failure::SelfContainment)
    );
    state.lock().unwrap().case_insensitive = true;
    let case_renamed = dir.join_child("Renamed.bin").unwrap();
    move_entry(
        &endpoint,
        "secret",
        &renamed,
        &case_renamed,
        false,
        false,
        &cancel,
    )
    .unwrap();
    assert!(
        state
            .lock()
            .unwrap()
            .files
            .contains_key(&case_renamed.canonical())
    );
    state.lock().unwrap().case_insensitive = false;

    // 4. Copy
    let copied = unique.join_child("Copied.bin").unwrap();
    copy_entry(
        &endpoint,
        "secret",
        &case_renamed,
        &copied,
        false,
        false,
        &cancel,
    )
    .unwrap();
    assert_eq!(
        state.lock().unwrap().files.get(&copied.canonical()),
        Some(&payload)
    );
    assert_eq!(
        copy_entry(
            &endpoint,
            "secret",
            &case_renamed,
            &copied,
            false,
            false,
            &cancel
        ),
        Err(Failure::Conflict)
    );

    // 5. Delete (and root delete protection)
    assert_eq!(
        delete_entry(&endpoint, "secret", &root_path, true, &cancel),
        Err(Failure::Protocol("root_immutable"))
    );
    delete_entry(&endpoint, "secret", &copied, false, &cancel).unwrap();
    assert!(
        !state
            .lock()
            .unwrap()
            .files
            .contains_key(&copied.canonical())
    );

    let _ = std::fs::remove_dir_all(&local_root);
}

#[test]
fn webdav_copy_unsupported_and_upload_temp_failure_cleanups() {
    let state = Arc::new(Mutex::new(MockDavState::new()));
    state.lock().unwrap().reject_copy = true;
    state.lock().unwrap().reject_move = true;
    state
        .lock()
        .unwrap()
        .files
        .insert("/dav/mount/existing.txt".to_owned(), b"original".to_vec());
    let (port, _server) = start_mock_dav(Arc::clone(&state));
    let endpoint = endpoint(port);
    let cancel = Arc::new(AtomicBool::new(false));
    let src = ResourcePath::parse_root("/dav/mount/existing.txt").unwrap();
    let dst = ResourcePath::parse_root("/dav/mount/copy.txt").unwrap();

    // Unsupported COPY returns explicit error and never leaves local/remote half-copy
    assert_eq!(
        copy_entry(&endpoint, "secret", &src, &dst, false, false, &cancel),
        Err(Failure::UnsupportedCopy)
    );
    assert!(!state.lock().unwrap().files.contains_key(&dst.canonical()));

    // Unsupported MOVE during temp-upload commit cleans up temp and never overwrites
    let local_root =
        std::env::temp_dir().join(format!("asterfiles-webdav-tempfail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&local_root);
    std::fs::create_dir_all(&local_root).unwrap();
    let local_file = local_root.join("new.txt");
    std::fs::write(&local_file, b"new-bytes").unwrap();
    let err = upload_file(
        &endpoint,
        "secret",
        &local_file,
        &dst,
        false,
        &cancel,
        &mut |_| {},
        &mut |_, _| {},
    )
    .unwrap_err();
    assert_eq!(err, Failure::UnsupportedTempUpload);
    assert_eq!(state.lock().unwrap().files.len(), 1);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .files
            .get("/dav/mount/existing.txt")
            .map(Vec::as_slice),
        Some(b"original".as_slice())
    );

    // If temp DELETE also fails, reports exact temp_path via TempLeftover
    state.lock().unwrap().reject_delete_temp = true;
    let err = upload_file(
        &endpoint,
        "secret",
        &local_file,
        &dst,
        false,
        &cancel,
        &mut |_| {},
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Failure::TempLeftover { ref reason, ref temp_path }
        if **reason == Failure::UnsupportedTempUpload && temp_path.contains(".asterfiles-upload-")
    ));
    let _ = std::fs::remove_dir_all(&local_root);
}

#[test]
fn webdav_tree_upload_handles_conflicts_and_rejects_cross_origin_write_redirect() {
    let state = Arc::new(Mutex::new(MockDavState::new()));
    let (port, _server) = start_mock_dav(Arc::clone(&state));
    let ep = endpoint(port);
    let cancel = Arc::new(AtomicBool::new(false));
    let local_root =
        std::env::temp_dir().join(format!("asterfiles-webdav-treeup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&local_root);
    std::fs::create_dir_all(local_root.join("folder/sub")).unwrap();
    std::fs::create_dir_all(local_root.join("folder/.asterfiles-cleanup")).unwrap();
    std::fs::write(
        local_root.join("folder/.asterfiles-cleanup/junk.bin"),
        b"ignore",
    )
    .unwrap();
    std::fs::write(local_root.join("folder/a.txt"), b"hello").unwrap();
    std::fs::write(local_root.join("folder/sub/b.txt"), b"world").unwrap();

    let remote_root = ResourcePath::parse_root("/dav/mount").unwrap();
    let finish = upload_tree(
        &ep,
        "secret",
        &local_root.join("folder"),
        &remote_root,
        &cancel,
        &mut |_, _, _| ConflictAction::Skip,
        &mut |_| {},
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(finish.path.canonical(), "/dav/mount/folder");
    {
        let guard = state.lock().unwrap();
        assert_eq!(
            guard
                .files
                .get("/dav/mount/folder/a.txt")
                .map(Vec::as_slice),
            Some(b"hello".as_slice())
        );
        assert_eq!(
            guard
                .files
                .get("/dav/mount/folder/sub/b.txt")
                .map(Vec::as_slice),
            Some(b"world".as_slice())
        );
        assert!(
            !guard
                .files
                .contains_key("/dav/mount/folder/.asterfiles-cleanup/junk.bin")
        );
    }

    // Re-upload with KeepBoth creates folder (2)
    let finish2 = upload_tree(
        &ep,
        "secret",
        &local_root.join("folder"),
        &remote_root,
        &cancel,
        &mut |_, _, _| ConflictAction::KeepBoth,
        &mut |_| {},
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(finish2.path.canonical(), "/dav/mount/folder (2)");

    // Cross-origin redirect on write request (MKCOL) is rejected
    let (redir_port, _redir_server) = serve(|_req, mut stream| {
        let _ = write!(
            stream,
            "HTTP/1.1 307 Temporary Redirect\r\nConnection: close\r\nLocation: https://evil.example/dav/mount/evil\r\nContent-Length: 0\r\n\r\n"
        );
    });
    let redir_ep = endpoint(redir_port);
    assert_eq!(
        create_directory(
            &redir_ep,
            "secret",
            &remote_root.join_child("evil").unwrap(),
            &cancel
        ),
        Err(Failure::Redirect(RedirectReject::CrossOrigin))
    );

    let _ = std::fs::remove_dir_all(&local_root);
}

#[test]
fn webdav_upload_cancel_mid_stream_cleans_up_temp_file() {
    let state = Arc::new(Mutex::new(MockDavState::new()));
    let (port, _server) = start_mock_dav(Arc::clone(&state));
    let ep = endpoint(port);
    let local_root =
        std::env::temp_dir().join(format!("asterfiles-webdav-cancelup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&local_root);
    std::fs::create_dir_all(&local_root).unwrap();
    let local_file = local_root.join("big.bin");
    std::fs::write(&local_file, vec![0x11u8; 1024 * 1024]).unwrap();

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_in_progress = Arc::clone(&cancel);
    let dest = ResourcePath::parse_root("/dav/mount/big.bin").unwrap();
    let err = upload_file(
        &ep,
        "secret",
        &local_file,
        &dest,
        false,
        &cancel,
        &mut |_| {},
        &mut |sent, _| {
            if sent > 0 {
                cancel_in_progress.store(true, Ordering::Release);
            }
        },
    )
    .unwrap_err();
    assert_eq!(err, Failure::Cancelled);
    let guard = state.lock().unwrap();
    assert!(!guard.files.contains_key("/dav/mount/big.bin"));
    assert!(guard.files.is_empty());
    drop(guard);
    let _ = std::fs::remove_dir_all(&local_root);
}
