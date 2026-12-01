//! Per-socket framed reader/writer loop + TCP/UDS listeners.
//! Handles both OP_MSG (2013) and legacy OP_QUERY (2001/2004) handshake path.

use std::net::SocketAddr;

use bson::{Bson, Document};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};

use kryptondb_protocol::header::MAX_MESSAGE_LEN;
use kryptondb_protocol::{op_query, OpMsg};

use crate::router::Router;

mod hello;

static SERVER_REQ_ID: AtomicI32 = AtomicI32::new(1);

pub fn default_socket_path() -> PathBuf {
    #[cfg(windows)]
    {
        return PathBuf::from(r"\\.\pipe\kryptondb");
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/tmp/kryptondb.sock")
    }
}

// ── TCP ─────────────────────────────────────────────────────────────────────

/// Bind TCP synchronously so a busy port fails startup instead of the process
/// printing "ready" and exiting with status 0.
pub fn bind_tcp(addr: SocketAddr) -> std::io::Result<tokio::net::TcpListener> {
    let listener = std::net::TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    tokio::net::TcpListener::from_std(listener)
}

/// Accept until the task is aborted. Connections observe `shutdown` and close
/// on their next read, so a signal is not swallowed by an idle pooled socket.
pub async fn serve_tcp(
    listener: tokio::net::TcpListener,
    router: Arc<Router>,
    connection_limit: Arc<tokio::sync::Semaphore>,
    io_timeout: Duration,
    idle_timeout: Duration,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let local = listener.local_addr().ok();
    tracing::info!("TCP listening on {:?}", local);
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            result = listener.accept() => {
                match result {
                    Ok((stream, _)) => {
                        // mongod sets TCP_NODELAY on every accepted socket: the wire
                        // protocol is request→response, and Nagle's delay (plus the
                        // peer's delayed ACK) adds ~0.6 ms to every small command
                        // round trip, probed: ping 1.1 ms → matches mongod's 0.5 ms.
                        let _ = stream.set_nodelay(true);
                        let permit = match connection_limit.clone().try_acquire_owned() {
                            Ok(permit) => permit,
                            Err(_) => {
                                tracing::debug!("connection limit reached; rejecting TCP connection");
                                drop(stream);
                                continue;
                            }
                        };
                        let router = router.clone();
                        let shutdown = shutdown.clone();
                        connections.spawn(async move {
                            let _permit = permit;
                            handle_conn(stream, router, io_timeout, idle_timeout, shutdown).await;
                        });
                    }
                    Err(e) => tracing::warn!("accept error: {}", e),
                }
            }
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if let Err(e) = result {
                    tracing::warn!("TCP connection task failed: {}", e);
                }
            }
        }
    }
    drain_connections(&mut connections).await;
}

// ── Unix socket / Windows named pipe ────────────────────────────────────────

/// A bound socket listener (UDS on Unix, named pipe on Windows).
pub enum UdsListener {
    #[cfg(unix)]
    Unix(tokio::net::UnixListener),
    #[cfg(windows)]
    Pipe(tokio::net::windows::named_pipe::NamedPipeServer),
}

/// A socket that is bound and ready to accept. `path` is what the operator
/// passed (socket path or pipe name).
pub struct UdsBinding {
    pub listener: UdsListener,
    pub path: PathBuf,
    #[cfg(windows)]
    pub pipe_name: String,
}

impl UdsBinding {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Is an existing UDS path a live listener? A connect that succeeds means
/// another process owns it; `ConnectionRefused` means it is a stale file.
#[cfg(unix)]
fn uds_is_live(path: &Path) -> std::io::Result<bool> {
    match std::os::unix::net::UnixStream::connect(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Secure bind: refuse to clobber a live server or a non-socket file, remove
/// only verifiably stale sockets, and cap permissions at 0600.
#[cfg(unix)]
pub fn bind_uds(path: &Path) -> std::io::Result<UdsBinding> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            let ft = meta.file_type();
            if ft.is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("refusing to replace symlink at {}", path.display()),
                ));
            }
            if !ft.is_socket() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("{} exists and is not a socket", path.display()),
                ));
            }
            if uds_is_live(path)? {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AddrInUse,
                    format!(
                        "{} is in use by another process (use --no-socket or a different --socket)",
                        path.display()
                    ),
                ));
            }
            std::fs::remove_file(path)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let listener = std::os::unix::net::UnixListener::bind(path)?;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    listener.set_nonblocking(true)?;
    Ok(UdsBinding {
        listener: UdsListener::Unix(tokio::net::UnixListener::from_std(listener)?),
        path: path.to_path_buf(),
    })
}

#[cfg(windows)]
pub fn bind_uds(path: &Path) -> std::io::Result<UdsBinding> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = match path.to_str() {
        Some(s) if s.starts_with(r"\\.\pipe\") => s.to_string(),
        _ => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "{} is not a named-pipe path (expected \\\\.\\pipe\\<name>)",
                    path.display()
                ),
            ))
        }
    };
    let listener = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&name)?;
    Ok(UdsBinding {
        listener: UdsListener::Pipe(listener),
        path: path.to_path_buf(),
        pipe_name: name,
    })
}

#[cfg(not(any(unix, windows)))]
pub fn bind_uds(path: &Path) -> std::io::Result<UdsBinding> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        format!(
            "socket listeners are not supported on this platform (requested {})",
            path.display()
        ),
    ))
}

/// Accept until the task is aborted. The bound socket is already live when this
/// returns, so the caller may advertise readiness before awaiting it.
pub async fn serve_uds(
    binding: UdsBinding,
    router: Arc<Router>,
    connection_limit: Arc<tokio::sync::Semaphore>,
    io_timeout: Duration,
    idle_timeout: Duration,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut connections = tokio::task::JoinSet::new();
    match binding.listener {
        #[cfg(unix)]
        UdsListener::Unix(listener) => {
            let path = binding.path.clone();
            tracing::info!("UDS listening on {:?}", path);
            loop {
                tokio::select! {
                    _ = shutdown.changed() => break,
                    result = listener.accept() => {
                        match result {
                            Ok((stream, _)) => {
                                let permit = match connection_limit.clone().try_acquire_owned() {
                                    Ok(permit) => permit,
                                    Err(_) => {
                                        tracing::debug!("connection limit reached; rejecting UDS connection");
                                        drop(stream);
                                        continue;
                                    }
                                };
                                let router = router.clone();
                                let shutdown = shutdown.clone();
                                connections.spawn(async move {
                                    let _permit = permit;
                                    handle_conn(stream, router, io_timeout, idle_timeout, shutdown).await;
                                });
                            }
                            Err(e) => tracing::warn!("uds accept error: {}", e),
                        }
                    }
                    Some(result) = connections.join_next(), if !connections.is_empty() => {
                        if let Err(e) = result {
                            tracing::warn!("UDS connection task failed: {}", e);
                        }
                    }
                }
            }
            drain_connections(&mut connections).await;
        }
        #[cfg(windows)]
        UdsListener::Pipe(mut listener) => {
            let name = binding.pipe_name;
            tracing::info!("NAMED PIPE listening on {}", name);
            // Pre-create the next server before connect() resolves to avoid
            // NotFound races (Tokio docs).
            loop {
                tokio::select! {
                    _ = shutdown.changed() => break,
                    result = listener.connect() => {
                        match result {
                            Ok(()) => {
                                let next = match tokio::net::windows::named_pipe::ServerOptions::new()
                                    .create(&name)
                                {
                                    Ok(n) => n,
                                    Err(e) => {
                                        tracing::error!("failed to recreate pipe: {}", e);
                                        break;
                                    }
                                };
                                let connected = std::mem::replace(&mut listener, next);
                                let permit = match connection_limit.clone().try_acquire_owned() {
                                    Ok(permit) => permit,
                                    Err(_) => {
                                        tracing::debug!("connection limit reached; rejecting named pipe connection");
                                        drop(connected);
                                        continue;
                                    }
                                };
                                let router = router.clone();
                                let shutdown = shutdown.clone();
                                connections.spawn(async move {
                                    let _permit = permit;
                                    handle_conn(connected, router, io_timeout, idle_timeout, shutdown).await;
                                });
                            }
                            Err(e) => {
                                tracing::warn!("pipe accept error: {}", e);
                            }
                        }
                    }
                    Some(result) = connections.join_next(), if !connections.is_empty() => {
                        if let Err(e) = result {
                            tracing::warn!("named pipe connection task failed: {}", e);
                        }
                    }
                }
            }
            drain_connections(&mut connections).await;
        }
        #[cfg(not(any(unix, windows)))]
        _ => {
            let _ = (router, connection_limit, io_timeout, idle_timeout, shutdown);
            tracing::warn!("socket listener not supported on this platform");
        }
    }
}

/// Let active requests finish after shutdown, then apply a bounded hard stop.
async fn drain_connections(connections: &mut tokio::task::JoinSet<()>) {
    let drain = async {
        while let Some(result) = connections.join_next().await {
            if let Err(e) = result {
                tracing::warn!("connection task failed during shutdown: {}", e);
            }
        }
    };
    if tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .is_err()
    {
        tracing::warn!("connection drain exceeded 5 seconds; aborting remaining connections");
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    }
}

/// Remove a socket path this process owns (called on graceful shutdown).
#[cfg(unix)]
pub fn remove_uds_file(path: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        use std::os::unix::fs::FileTypeExt;
        if meta.file_type().is_socket() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(not(unix))]
pub fn remove_uds_file(_path: &Path) {}

/// Is this reply a hello/isMaster answer? The negotiation is completed by
/// stamping the chosen compressor into it.
fn is_handshake_body(body: &Document) -> bool {
    body.contains_key("isWritablePrimary")
        || body.contains_key("ismaster")
        || body.contains_key("helloOk")
}

/// mongod answers every undecodable message loudly and keeps the connection
/// alive (probed 8.3.9): over-deep BSON is `code 15 Overflow`, any other
/// malformed body is `code 22 InvalidBSON`. kryptondb must never answer a
/// malformed frame by dropping the connection.
fn protocol_error_reply(e: &kryptondb_protocol::OpMsgError, request_id: i32) -> OpMsg {
    let body = match e {
        kryptondb_protocol::OpMsgError::BsonDepth(path) => bson::doc! {
            "ok": 0.0,
            "errmsg": format!(
                "BSONObj exceeds maximum nested object depth in element with field name '{}' in object with unknown _id",
                path
            ),
            "code": 15_i32,
            "codeName": "Overflow",
        },
        other => bson::doc! {
            "ok": 0.0,
            "errmsg": other.to_string(),
            "code": 22_i32,
            "codeName": "InvalidBSON",
        },
    };
    OpMsg::with_body(
        body,
        SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
        request_id,
    )
}

// ── Connection loop ─────────────────────────────────────────────────────────

async fn handle_conn<S>(
    stream: S,
    router: Arc<Router>,
    io_timeout: Duration,
    idle_timeout: Duration,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let mut stream = BufReader::with_capacity(4096, stream);
    // The compressor this connection negotiated through `hello`: every
    // reply after the negotiation is wrapped in OP_COMPRESSED with it.
    let mut negotiated: Option<kryptondb_protocol::compression::Compressor> = None;
    // Idle wait uses idle_timeout; once a frame header arrives, subsequent
    // reads/writes use io_timeout (frame deadline). idle_timeout=0 ⇒ wait forever.
    let mut idle_deadline = if idle_timeout.is_zero() {
        None
    } else {
        Some(tokio::time::Instant::now() + idle_timeout)
    };
    'connection: loop {
        let mut header = [0u8; 16];
        // Header read: idle timeout governs waiting for the *next* request.
        // Once bytes arrive, the rest of the frame is governed by io_timeout.
        // With idle_timeout=0 (default) there is no idle kill, driver pools stay alive.
        // Shutdown wins over an idle read so a signal never hangs on a pooled socket.
        let header_res: Result<(), ()> = match idle_deadline {
            None => tokio::select! {
                _ = shutdown.changed() => Err(()),
                r = stream.read_exact(&mut header) => r.map(|_| ()).map_err(|_| ()),
            },
            Some(d) => tokio::select! {
                _ = shutdown.changed() => Err(()),
                r = tokio::time::timeout_at(d, stream.read_exact(&mut header)) => {
                    r.map_err(|_| ()).and_then(|r| r.map(|_| ()).map_err(|_| ()))
                }
            },
        };
        if header_res.is_err() {
            break;
        }
        // After a frame, reset idle deadline for the next idle wait (if configured).
        idle_deadline = if idle_timeout.is_zero() {
            None
        } else {
            Some(tokio::time::Instant::now() + idle_timeout)
        };
        let message_length = i32::from_le_bytes(header[0..4].try_into().unwrap());
        let request_id = i32::from_le_bytes(header[4..8].try_into().unwrap());
        let _response_to = i32::from_le_bytes(header[8..12].try_into().unwrap());
        let op_code = i32::from_le_bytes(header[12..16].try_into().unwrap());
        if message_length < 16 || message_length as usize > MAX_MESSAGE_LEN {
            break;
        }
        let body_len = (message_length as usize).saturating_sub(16);
        if body_len == 0 {
            break;
        }
        let mut body = vec![0u8; body_len];
        match tokio::time::timeout(io_timeout, stream.read_exact(&mut body)).await {
            Ok(Ok(_)) => {}
            _ => break,
        }
        let mut raw = Vec::with_capacity(16 + body_len);
        raw.extend_from_slice(&header);
        raw.extend_from_slice(&body);

        match op_code {
            2013 | 2012 => match if op_code == 2013 {
                kryptondb_protocol::decode_from_bytes(&raw)
            } else {
                kryptondb_protocol::compression::decode_op_compressed(&raw)
            } {
                Ok(msg) => {
                    // hello carries the client's compression list: pick the
                    // first compressor both sides support (mongod's rule).
                    if negotiated.is_none() {
                        if let Some(Bson::Array(names)) = msg.body.get("compression") {
                            let list: Vec<String> = names
                                .iter()
                                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                                .collect();
                            negotiated =
                                kryptondb_protocol::compression::Compressor::negotiate(&list);
                        }
                    }
                    let no_reply =
                        msg.flag_bits & kryptondb_protocol::op_msg::FLAG_MORE_TO_COME != 0;
                    let exhaust =
                        msg.flag_bits & kryptondb_protocol::op_msg::FLAG_EXHAUST_ALLOWED != 0;
                    let checksum =
                        msg.flag_bits & kryptondb_protocol::op_msg::FLAG_CHECKSUM_PRESENT != 0;
                    // Probed on mongod 8.3.9: exhaust begins on a getMore, not
                    // on the find that opens the cursor.
                    let command = msg.body.keys().next().map(String::as_str).unwrap_or("");
                    let exhaust_get_more = exhaust && command == "getMore";
                    let db = exhaust_get_more
                        .then(|| msg.body.get_str("$db").unwrap_or("test").to_owned());
                    let heartbeat = hello::AwaitableHello::parse(command, &msg.body, exhaust);
                    // The router's reply is kept whole: a byte-composed reply
                    // carries its batch in `raw_body` and nothing in `body`.
                    let reply = router.handle_async(msg).await;
                    if no_reply {
                        // moreToCome: the client asked for no reply.
                        continue;
                    }
                    let mut resp = OpMsg {
                        request_id: SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                        response_to: request_id,
                        flag_bits: if checksum {
                            kryptondb_protocol::op_msg::FLAG_CHECKSUM_PRESENT
                        } else {
                            0
                        },
                        body: reply.body,
                        sequences: reply.sequences,
                        raw_body: reply.raw_body,
                    };
                    // Every hello reply names the connection's compressor
                    // (an empty list when nothing was negotiated).
                    if is_handshake_body(&resp.body) {
                        resp.body.insert(
                            "compression",
                            kryptondb_protocol::compression::hello_compression_field(negotiated),
                        );
                    }
                    let base_flags = resp.flag_bits;
                    let (mut heartbeat_delay, stream_delay) = if is_handshake_body(&resp.body) {
                        match heartbeat {
                            Ok(Some(heartbeat)) => match heartbeat.initial_delay(&resp.body) {
                                Ok(delay) => (delay, exhaust.then(|| heartbeat.delay())),
                                Err(e) => {
                                    resp.body = e;
                                    (Duration::ZERO, None)
                                }
                            },
                            Err(e) => {
                                resp.body = e;
                                (Duration::ZERO, None)
                            }
                            Ok(None) => (Duration::ZERO, None),
                        }
                    } else {
                        (Duration::ZERO, None)
                    };
                    let mut current = resp;
                    loop {
                        if !heartbeat_delay.is_zero() {
                            if !hello::wait(&mut stream, &mut shutdown, heartbeat_delay).await {
                                break 'connection;
                            }
                            current.body.insert("localTime", bson::DateTime::now());
                        }
                        // A byte-composed reply carries no parsed body, its
                        // cursor id is read off the composed bytes.
                        let cursor_id = current
                            .raw_body
                            .as_deref()
                            .and_then(kryptondb_core::raw::raw_cursor_id)
                            .or_else(|| {
                                current
                                    .body
                                    .get_document("cursor")
                                    .ok()
                                    .and_then(|c| c.get("id"))
                                    .and_then(|v| v.as_i64())
                            })
                            .unwrap_or(0);
                        let more = stream_delay.is_some() || (exhaust_get_more && cursor_id != 0);
                        current.flag_bits = base_flags
                            | if more {
                                kryptondb_protocol::op_msg::FLAG_MORE_TO_COME
                            } else {
                                0
                            };
                        let out = match negotiated {
                            Some(c) => {
                                kryptondb_protocol::compression::encode_op_compressed(&current, c)
                                    .unwrap_or_else(|_| {
                                        kryptondb_protocol::op_msg::encode_to_bytes(&current)
                                    })
                            }
                            None => kryptondb_protocol::op_msg::encode_to_bytes(&current),
                        };
                        if tokio::time::timeout(io_timeout, stream.write_all(&out))
                            .await
                            .map(|r| r.is_err())
                            .unwrap_or(true)
                        {
                            break 'connection;
                        }
                        if !more {
                            break;
                        }
                        if let Some(delay) = stream_delay {
                            heartbeat_delay = delay;
                            current.response_to = current.request_id;
                            current.request_id = SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        let gm = OpMsg::with_body(
                            bson::doc! {
                                "getMore": cursor_id,
                                "batchSize": 101_i32,
                                "$db": db.as_deref().unwrap_or("test"),
                            },
                            SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                            request_id,
                        );
                        let next = router.handle_async(gm).await;
                        let empty = next
                            .body
                            .get_document("cursor")
                            .ok()
                            .and_then(|c| c.get("nextBatch"))
                            .and_then(|v| v.as_array())
                            .is_some_and(|a| a.is_empty());
                        current = next;
                        if empty {
                            current.flag_bits = base_flags;
                            let out = match negotiated {
                                Some(c) => kryptondb_protocol::compression::encode_op_compressed(
                                    &current, c,
                                )
                                .unwrap_or_else(|_| {
                                    kryptondb_protocol::op_msg::encode_to_bytes(&current)
                                }),
                                None => kryptondb_protocol::op_msg::encode_to_bytes(&current),
                            };
                            let _ = tokio::time::timeout(io_timeout, stream.write_all(&out)).await;
                            break;
                        }
                    }
                }
                Err(e) => {
                    tracing::debug!("OP_MSG decode error: {}", e);
                    // A wire-integrity failure (bad CRC) closes the
                    // connection like mongod; everything else is answered.
                    if matches!(e, kryptondb_protocol::OpMsgError::ChecksumMismatch) {
                        break;
                    }
                    let reply = protocol_error_reply(&e, request_id);
                    let out = match negotiated {
                        Some(c) => kryptondb_protocol::compression::encode_op_compressed(&reply, c)
                            .unwrap_or_else(|_| {
                                kryptondb_protocol::op_msg::encode_to_bytes(&reply)
                            }),
                        None => kryptondb_protocol::op_msg::encode_to_bytes(&reply),
                    };
                    if tokio::time::timeout(io_timeout, stream.write_all(&out))
                        .await
                        .map(|r| r.is_err())
                        .unwrap_or(true)
                    {
                        break;
                    }
                    continue;
                }
            },
            2001 | 2004 => {
                match op_query::parse_op_query(&raw) {
                    Ok(q) => {
                        let mut body_doc = q.query.clone();
                        if !body_doc.contains_key("$db") {
                            let db = q.namespace.split('.').next().unwrap_or("admin");
                            // Validate $db name
                            if kryptondb_core::engine::validate_db_name(db).is_err() {
                                break;
                            }
                            body_doc.insert("$db", db);
                        }
                        let cmd_name = body_doc.keys().next().cloned().unwrap_or_default();
                        let synthetic = OpMsg::with_body(body_doc, q.request_id, 0);
                        let resp_body = router.handle_async(synthetic).await.body;
                        tracing::debug!("OP_QUERY cmd={}", cmd_name);
                        let out = op_query::encode_op_reply(
                            SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                            request_id,
                            vec![resp_body],
                        );
                        if tokio::time::timeout(io_timeout, stream.write_all(&out))
                            .await
                            .map(|r| r.is_err())
                            .unwrap_or(true)
                        {
                            break;
                        }
                    }
                    Err(e) => {
                        tracing::debug!("OP_QUERY decode error: {}", e);
                        break;
                    }
                }
            }
            // Legacy opcodes 2005 (OP_GET_MORE) / 2007 (OP_KILL_CURSORS) now
            // proxy to the OP_MSG handlers so legacy clients get real batches.
            2005 => {
                // OP_GET_MORE: body is {cursorId: i64, batchSize: i32}
                let cursor_id = if raw.len() >= 24 {
                    i64::from_le_bytes(raw[16..24].try_into().unwrap_or([0; 8]))
                } else {
                    0
                };
                let batch_size = if raw.len() >= 28 {
                    i32::from_le_bytes(raw[24..28].try_into().unwrap_or([0; 4]))
                } else {
                    101
                };
                let resp = router
                    .handle_async(OpMsg::with_body(
                        bson::doc! { "getMore": cursor_id, "batchSize": batch_size },
                        request_id,
                        0,
                    ))
                    .await;
                let docs = match resp.body.get("cursor") {
                    Some(bson::Bson::Document(c)) => match c.get("nextBatch") {
                        Some(bson::Bson::Array(a)) => a
                            .iter()
                            .filter_map(|v| {
                                if let bson::Bson::Document(d) = v {
                                    Some(d.clone())
                                } else {
                                    None
                                }
                            })
                            .collect(),
                        _ => vec![],
                    },
                    _ => match resp.body.get("cursor") {
                        Some(bson::Bson::Document(c)) => match c.get("firstBatch") {
                            Some(bson::Bson::Array(a)) => a
                                .iter()
                                .filter_map(|v| {
                                    if let bson::Bson::Document(d) = v {
                                        Some(d.clone())
                                    } else {
                                        None
                                    }
                                })
                                .collect(),
                            _ => vec![],
                        },
                        _ => vec![],
                    },
                };
                let final_cursor = cursor_id;
                let out = op_query::encode_op_reply_with_cursor(
                    SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                    request_id,
                    final_cursor,
                    0,
                    docs,
                );
                if tokio::time::timeout(io_timeout, stream.write_all(&out))
                    .await
                    .map(|r| r.is_err())
                    .unwrap_or(true)
                {
                    break;
                }
            }
            2007 => {
                // OP_KILL_CURSORS: body is {cursors: [<i64>, ...]} (int32 nCursors + i64s)
                let mut ids = Vec::new();
                if raw.len() >= 20 {
                    let n = i32::from_le_bytes(raw[16..20].try_into().unwrap_or([0; 4])) as usize;
                    for i in 0..n.min(1000) {
                        let off = 20 + i * 8;
                        if off + 8 <= raw.len() {
                            ids.push(i64::from_le_bytes(raw[off..off + 8].try_into().unwrap()));
                        }
                    }
                }
                let resp = router
                    .handle_async(OpMsg::with_body(
                        bson::doc! { "killCursors": "", "cursors": bson::Bson::Array(ids.iter().map(|id| bson::Bson::Int64(*id)).collect()) },
                        request_id,
                        0,
                    ))
                    .await;
                let out = op_query::encode_op_reply(
                    SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                    request_id,
                    vec![resp.body],
                );
                if tokio::time::timeout(io_timeout, stream.write_all(&out))
                    .await
                    .map(|r| r.is_err())
                    .unwrap_or(true)
                {
                    break;
                }
            }
            _ => {
                // Unknown opcode: never silently drop, send a protocol error frame then close.
                tracing::debug!("unsupported opcode {}", op_code);
                let out = op_query::encode_op_reply(
                    SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                    request_id,
                    vec![
                        bson::doc! { "ok": 0.0, "errmsg": format!("unsupported opcode {}", op_code), "code": 89_i32, "codeName": "UnsupportedOpCode" },
                    ],
                );
                let _ = tokio::time::timeout(io_timeout, stream.write_all(&out))
                    .await
                    .map(|r| r.is_err())
                    .unwrap_or(true);
                break;
            }
        }
    }
}
