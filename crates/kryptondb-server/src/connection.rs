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
    branch_caps: Arc<crate::branch_caps::BranchCaps>,
    io_timeout: Duration,
    idle_timeout: Duration,
    connection_wait: Duration,
    waiting: Arc<std::sync::atomic::AtomicUsize>,
    queue_limit: usize,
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
                    Ok((stream, peer)) => {
                        // mongod sets TCP_NODELAY on every accepted socket: the wire
                        // protocol is request→response, and Nagle's delay (plus the
                        // peer's delayed ACK) adds ~0.6 ms to every small command
                        // round trip, probed: ping 1.1 ms → matches mongod's 0.5 ms.
                        let _ = stream.set_nodelay(true);
                        let limit = connection_limit.clone();
                        let router = router.clone();
                        let branch_caps = branch_caps.clone();
                        let shutdown = shutdown.clone();
                        let waiting = waiting.clone();
                        connections.spawn(async move {
                            serve_connection(
                                stream,
                                limit,
                                branch_caps,
                                router,
                                io_timeout,
                                idle_timeout,
                                shutdown,
                                connection_wait,
                                waiting,
                                queue_limit,
                                Some(peer),
                            )
                            .await;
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
    branch_caps: Arc<crate::branch_caps::BranchCaps>,
    io_timeout: Duration,
    idle_timeout: Duration,
    connection_wait: Duration,
    waiting: Arc<std::sync::atomic::AtomicUsize>,
    queue_limit: usize,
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
                                let limit = connection_limit.clone();
                                let router = router.clone();
                                let branch_caps = branch_caps.clone();
                                let shutdown = shutdown.clone();
                                let waiting = waiting.clone();
                                connections.spawn(async move {
                                    serve_connection(
                                        stream,
                                        limit,
                                        branch_caps,
                                        router,
                                        io_timeout,
                                        idle_timeout,
                                        shutdown,
                                        connection_wait,
                                        waiting.clone(),
                                        queue_limit,
                                        None,
                                    )
                                    .await;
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
                                let limit = connection_limit.clone();
                                let router = router.clone();
                                let branch_caps = branch_caps.clone();
                                let shutdown = shutdown.clone();
                                let waiting = waiting.clone();
                                connections.spawn(async move {
                                    serve_connection(
                                        connected,
                                        limit,
                                        branch_caps,
                                        router,
                                        io_timeout,
                                        idle_timeout,
                                        shutdown,
                                        connection_wait,
                                        waiting.clone(),
                                        queue_limit,
                                        // A named pipe has no peer socket
                                        // address; the UDS branch passes None
                                        // for the same reason.
                                        None,
                                    )
                                    .await;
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

/// Encode one reply as a wire frame, reporting failure instead of handing
/// back an empty buffer: a zero-length message leaves a driver waiting on a
/// reply that can never arrive.
fn encode_frame(
    msg: &kryptondb_protocol::OpMsg,
    negotiated: Option<kryptondb_protocol::compression::Compressor>,
) -> Option<Vec<u8>> {
    if let Some(compressor) = negotiated {
        if let Ok(bytes) = kryptondb_protocol::compression::encode_op_compressed(msg, compressor) {
            return Some(bytes);
        }
    }
    msg.try_encode_to_bytes().ok()
}

/// The frame the connection writes for `msg`.
///
/// A reply past the 48 MB message cap has no frame at all, so it is answered
/// the way mongod answers a reply that cannot be a message: an error
/// document naming the size limit (`10334 BSONObjectTooLarge`), which the
/// client can act on. The alternative -- writing an empty frame -- leaves the
/// driver waiting until it times out.
fn wire_frame(
    msg: &kryptondb_protocol::OpMsg,
    negotiated: Option<kryptondb_protocol::compression::Compressor>,
) -> Vec<u8> {
    if let Some(frame) = encode_frame(msg, negotiated) {
        return frame;
    }
    let too_large = kryptondb_protocol::OpMsg {
        request_id: msg.request_id,
        response_to: msg.response_to,
        flag_bits: 0,
        body: bson::doc! {
            "ok": 0.0,
            "errmsg": "BSONObjectTooLarge: the reply exceeds the maximum message size",
            "code": 10334_i32,
            "codeName": "BSONObjectTooLarge",
        },
        sequences: Vec::new(),
        raw_body: None,
    };
    encode_frame(&too_large, negotiated).unwrap_or_default()
}

/// mongod answers every undecodable message loudly and keeps the connection
/// alive (probed 9.0.9): over-deep BSON is `code 15 Overflow`, any other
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

// ── The connection budget ───────────────────────────────────────────────────

/// What a connection over the budget gets: a permit, a refusal, or the
/// server's shutdown.
enum Permit {
    Granted(tokio::sync::OwnedSemaphorePermit),
    Refused,
    ShuttingDown,
}

/// Wait for a permit, or refuse the connection.
///
/// The budget is a semaphore and a connection that arrives when the budget
/// is full WAITS for a permit instead of being dropped: a burst of branch
/// creations is a queue, not a failure. When the wait runs out the
/// connection is refused with a MongoDB-shaped error, so the client reads an
/// error document rather than a closed socket.
async fn acquire_permit(
    limit: Arc<tokio::sync::Semaphore>,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
    wait: Duration,
) -> Permit {
    if *shutdown.borrow() {
        return Permit::ShuttingDown;
    }
    let wait = tokio::time::timeout(wait, limit.acquire_owned());
    tokio::pin!(wait);
    tokio::select! {
        _ = shutdown.changed() => Permit::ShuttingDown,
        result = &mut wait => match result {
            Ok(Ok(permit)) => Permit::Granted(permit),
            // The semaphore is closed, or the wait ran out.
            Ok(Err(_)) | Err(_) => Permit::Refused,
        },
    }
}

/// Take one connection: wait for a permit, then serve it.
async fn serve_connection<S>(
    stream: S,
    limit: Arc<tokio::sync::Semaphore>,
    branch_caps: Arc<crate::branch_caps::BranchCaps>,
    router: Arc<Router>,
    io_timeout: Duration,
    idle_timeout: Duration,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    wait: Duration,
    waiting: Arc<std::sync::atomic::AtomicUsize>,
    queue_limit: usize,
    peer: Option<std::net::SocketAddr>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    // The queue is BOUNDED: a connection that arrives when the queue is full
    // is refused at once, so a flood over the budget cannot park an
    // unbounded number of sockets and tasks.
    let queued = waiting.fetch_add(1, Ordering::SeqCst);
    if queued >= queue_limit {
        waiting.fetch_sub(1, Ordering::SeqCst);
        tracing::debug!("connection queue full; refusing the connection");
        reject_over_budget(stream).await;
        return;
    }
    let permit = acquire_permit(limit, &mut shutdown, wait).await;
    waiting.fetch_sub(1, Ordering::SeqCst);
    let _permit = match permit {
        Permit::Granted(permit) => permit,
        Permit::ShuttingDown => return,
        Permit::Refused => {
            tracing::debug!("connection budget exhausted; refusing the connection");
            reject_over_budget(stream).await;
            return;
        }
    };
    handle_conn(
        stream,
        branch_caps,
        router,
        io_timeout,
        idle_timeout,
        shutdown,
        peer,
    )
    .await;
}

/// The reply a connection over the budget receives.
///
/// The shape is MongoDB's: `ok: 0`, an `errmsg`, a `code` and a `codeName`.
///
/// **This is a KryptonDB product choice, not parity.** mongod's own
/// over-budget behaviour was not measured here: mongod 9.0.9 refuses neither
/// `--maxIncomingConnections` as a startup flag nor
/// `setParameter maxIncomingConnections`, so the behaviour could not be
/// reached from a probe. The code is 24 (`TooManyOpenFiles`), the closest
/// standard code for a server that cannot take another connection — it is
/// chosen here, not observed from mongod.
///
/// The choice is deliberate: a network error ("connection closed") tells an
/// agent nothing, so it retries blindly; a shaped error carries a code the
/// agent can read and back off from.
fn over_budget_reply() -> Document {
    bson::doc! {
        "ok": 0.0,
        "errmsg": "Too many connections, please try again later.",
        "code": 24i32,
        "codeName": "TooManyOpenFiles",
    }
}

/// Read the client's first frame — its handshake — take its request id, and
/// discard the rest.
///
/// Two things need it. The reply has to carry the request's id in
/// `response_to`, or the driver rejects it as a protocol error; and the
/// socket must hold no unread bytes when it closes, or the kernel sends an
/// RST that can discard the reply the client has not read yet.
async fn drain_pending_request<S>(stream: &mut S) -> Option<i32>
where
    S: tokio::io::AsyncRead + Unpin,
{
    let mut header = [0u8; 16];
    match tokio::time::timeout(Duration::from_millis(500), stream.read_exact(&mut header)).await {
        Ok(Ok(_)) => {}
        _ => return None,
    }
    let request_id = i32::from_le_bytes(header[4..8].try_into().unwrap());
    let message_length = i32::from_le_bytes(header[0..4].try_into().unwrap());
    let body_len = (message_length as usize).saturating_sub(16);
    if body_len > 0 && body_len <= MAX_MESSAGE_LEN {
        let mut body = vec![0u8; body_len];
        let _ =
            tokio::time::timeout(Duration::from_millis(500), stream.read_exact(&mut body)).await;
    }
    Some(request_id)
}

/// Tell the client the connection is refused, then close it politely.
///
/// The reply is written, the write half is shut down, and the rest of the
/// socket is drained: a socket closed with unread bytes in its receive
/// buffer is reset by the kernel, and the reset can throw away the reply.
async fn reject_over_budget<S>(mut stream: S)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let response_to = drain_pending_request(&mut stream).await;
    let reply = wire_frame(
        &OpMsg::with_body(
            over_budget_reply(),
            SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
            response_to.unwrap_or(0),
        ),
        None,
    );
    if tokio::time::timeout(Duration::from_secs(2), stream.write_all(&reply))
        .await
        .is_ok()
    {
        let _ = stream.flush().await;
    }
    let _ = stream.shutdown().await;
    let mut sink = [0u8; 4096];
    loop {
        match tokio::time::timeout(Duration::from_millis(250), stream.read(&mut sink)).await {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
            Ok(Ok(_)) => {}
        }
    }
}

// ── Connection loop ─────────────────────────────────────────────────────────

/// The branch slot a connection holds, given back when it ends.
///
/// The guard owns the release, so every exit path from the connection loop
/// — the normal end, the early `break`s, the shutdown path — gives the
/// slot back exactly once.
struct BranchSlot {
    db: Option<String>,
    caps: Arc<crate::branch_caps::BranchCaps>,
}

impl BranchSlot {
    fn new(caps: Arc<crate::branch_caps::BranchCaps>) -> Self {
        Self { db: None, caps }
    }

    fn release(&mut self) {
        if let Some(db) = self.db.take() {
            self.caps.release(&db);
        }
    }
}

impl Drop for BranchSlot {
    fn drop(&mut self) {
        self.release();
    }
}

/// The counter that names every connection (mongod's $currentOp
/// `connectionId`).
static NEXT_CONNECTION_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The counter that names every operation (mongod's $currentOp `opid`).
static NEXT_OP_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Note the command that is about to run, so `$currentOp` can answer with
/// it without cloning the full request BSON (such as bulk-insert arrays or
/// large query documents) on every request. Returns an RAII guard that
/// clears the in-flight op on every exit path.
fn register_op<'a>(
    conn: &'a kryptondb_core::active_ops::ConnGuard,
    msg: &kryptondb_protocol::OpMsg,
) -> kryptondb_core::active_ops::OpGuard<'a> {
    let command = msg.body.keys().next().cloned().unwrap_or_default();
    let db = msg.body.get_str("$db").unwrap_or("admin");
    let coll = msg.body.get_str(&command).unwrap_or("");
    // mongod's namespace: the collection a CRUD command runs against, and
    // the command namespace for the rest.
    let ns = if coll.is_empty() {
        format!("{db}.$cmd")
    } else {
        format!("{db}.{coll}")
    };
    let mut summary = Document::new();
    if !command.is_empty() {
        if !coll.is_empty() {
            summary.insert(command.clone(), Bson::String(coll.to_string()));
        } else {
            summary.insert(command.clone(), Bson::Int32(1));
        }
    }
    summary.insert("$db", db);
    if let Some(lsid) = msg.body.get("lsid") {
        summary.insert("lsid", lsid.clone());
    }
    let op = kryptondb_core::active_ops::RunningOp {
        command,
        ns,
        body: summary,
        started: std::time::Instant::now(),
        started_at: std::time::SystemTime::now(),
        opid: NEXT_OP_ID.fetch_add(1, Ordering::Relaxed) + 1,
    };
    conn.begin_op(op)
}

async fn handle_conn<S>(
    stream: S,
    branch_caps: Arc<crate::branch_caps::BranchCaps>,
    router: Arc<Router>,
    io_timeout: Duration,
    idle_timeout: Duration,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    peer: Option<std::net::SocketAddr>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let mut stream = BufReader::with_capacity(16 * 1024, stream);
    // Single reusable frame buffer per connection: avoids allocating a
    // separate `body` Vec and copying header + body into a second `raw` Vec
    // on every request.
    let mut raw: Vec<u8> = Vec::with_capacity(4096);
    // The compressor this connection negotiated through `hello`: every
    // reply after the negotiation is wrapped in OP_COMPRESSED with it.
    let mut negotiated: Option<kryptondb_protocol::compression::Compressor> = None;
    // The list the client asked for. The hello reply echoes it filtered to the
    // names this server supports (probed 9.0.9), which is a different answer
    // from `negotiated` — see `compression::hello_compression_field`.
    let mut requested: Vec<String> = Vec::new();
    // Idle wait uses idle_timeout; once a frame header arrives, subsequent
    // reads/writes use io_timeout (frame deadline). idle_timeout=0 ⇒ wait forever.
    let mut idle_deadline = if idle_timeout.is_zero() {
        None
    } else {
        Some(tokio::time::Instant::now() + idle_timeout)
    };
    // The branch this connection currently holds a slot for, if any. The
    // guard gives the slot back on EVERY exit path: the connection loop
    // leaves through several `break`s, and a leaked slot would refuse
    // every later connection to that branch.
    let mut held = BranchSlot::new(branch_caps.clone());
    // mongod names every connection with an id ($currentOp's
    // `connectionId` and `desc`); kryptondb counts them the same way.
    let connection_id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed) + 1;
    // The connection is registered for as long as it lives, so `$currentOp`
    // can answer with the connections that are idle too.
    let conn = router.connect(
        connection_id,
        peer.map(|p| p.to_string()).unwrap_or_default(),
    );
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
        let total_len = 16 + body_len;
        if raw.capacity() > 64 * 1024 && total_len <= 4096 {
            raw = Vec::with_capacity(4096);
        }
        raw.resize(total_len, 0);
        raw[..16].copy_from_slice(&header);
        match tokio::time::timeout(io_timeout, stream.read_exact(&mut raw[16..total_len])).await {
            Ok(Ok(_)) => {}
            _ => break,
        }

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
                            requested = list;
                        }
                    }
                    let no_reply =
                        msg.flag_bits & kryptondb_protocol::op_msg::FLAG_MORE_TO_COME != 0;
                    let exhaust =
                        msg.flag_bits & kryptondb_protocol::op_msg::FLAG_EXHAUST_ALLOWED != 0;
                    let checksum =
                        msg.flag_bits & kryptondb_protocol::op_msg::FLAG_CHECKSUM_PRESENT != 0;
                    // Probed on mongod 9.0.9: exhaust begins on a getMore, not
                    // on the find that opens the cursor.
                    let command = msg.body.keys().next().map(String::as_str).unwrap_or("");
                    let exhaust_get_more = exhaust && command == "getMore";
                    let db = exhaust_get_more
                        .then(|| msg.body.get_str("$db").unwrap_or("test").to_owned());
                    let heartbeat = hello::AwaitableHello::parse(command, &msg.body, exhaust);
                    // The per-branch connection cap: this connection holds a
                    // slot for the branch it is talking to. A connection that
                    // moves to another branch gives the old one back.
                    let target_db = msg.body.get_str("$db").ok().map(str::to_owned);
                    if let Some(db) = target_db.as_deref() {
                        if held.db.as_deref() != Some(db) {
                            held.release();
                            if branch_caps.acquire(db).is_err() {
                                let over = crate::branch_caps::over_branch_cap_reply(db);
                                let resp = OpMsg::with_body(
                                    over,
                                    SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                                    request_id,
                                );
                                let out = wire_frame(&resp, negotiated);
                                let _ =
                                    tokio::time::timeout(io_timeout, stream.write_all(&out)).await;
                                break;
                            }
                            held.db = Some(db.to_string());
                        }
                    }
                    // The command is registered while it runs, so $currentOp
                    // answers with the operations that are in flight (the
                    // way mongod does). The RAII guard clears the op on every
                    // exit path (including `moreToCome`, errors, and breaks).
                    let _op_guard = register_op(&conn, &msg);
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
                    // Every hello reply echoes the client's compressor list
                    // filtered to what this server supports, and omits the key
                    // entirely when nothing in it is supported (probed 9.0.9 —
                    // see `scripts/perf-campaign/probe_hello_compression.py`).
                    if is_handshake_body(&resp.body) {
                        if let Some(field) =
                            kryptondb_protocol::compression::hello_compression_field(&requested)
                        {
                            resp.body.insert("compression", field);
                        }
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
                        let out = wire_frame(&current, negotiated);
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
                            // Each heartbeat frame is a NEW reply to the
                            // client's original request: a fresh request id,
                            // and the client's id in responseTo.
                            current.response_to = request_id;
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
                        let mut next = router.handle_async(gm).await;
                        // Every exhaust frame answers the CLIENT's request and
                        // carries its own request id: a client that correlates
                        // batches reads both (the router builds its reply with
                        // a 0/0 pair, which no client can place).
                        next.request_id = SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed);
                        next.response_to = request_id;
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
                            let out = wire_frame(&current, negotiated);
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
                    let out = wire_frame(&reply, negotiated);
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
                        let out = op_query::try_encode_op_reply_with_cursor(
                            SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                            request_id,
                            0,
                            0,
                            std::slice::from_ref(&resp_body),
                        )
                        .unwrap_or_else(|_| {
                            let too_large = bson::doc! {
                                "ok": 0.0,
                                "errmsg": "BSONObjectTooLarge: the reply exceeds the maximum message size",
                                "code": 10334_i32,
                                "codeName": "BSONObjectTooLarge",
                            };
                            op_query::encode_op_reply(
                                SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                                request_id,
                                vec![too_large],
                            )
                        });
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
                        // The legacy opcode carries no `$db`: the cursor
                        // knows its namespace, and the command envelope
                        // requires the field.
                        bson::doc! { "getMore": cursor_id, "batchSize": batch_size, "$db": "admin" },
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
                let out = op_query::try_encode_op_reply_with_cursor(
                    SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                    request_id,
                    final_cursor,
                    0,
                    &docs,
                )
                .unwrap_or_else(|_| {
                    // The legacy batch does not fit one reply: answer the
                    // size error with the cursor still open, instead of
                    // sending a frame the client can never use.
                    op_query::encode_op_reply_with_cursor(
                        SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                        request_id,
                        final_cursor,
                        0,
                        vec![bson::doc! {
                            "ok": 0.0,
                            "errmsg": "BSONObjectTooLarge: the reply exceeds the maximum message size",
                            "code": 10334_i32,
                            "codeName": "BSONObjectTooLarge",
                        }],
                    )
                });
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
                        // Legacy OP_KILL_CURSORS names no database: cursors
                        // are killed by id, and the envelope still carries
                        // the required `$db`.
                        bson::doc! { "killCursors": "", "cursors": bson::Bson::Array(ids.iter().map(|id| bson::Bson::Int64(*id)).collect()), "$db": "admin" },
                        request_id,
                        0,
                    ))
                    .await;
                let out = op_query::try_encode_op_reply_with_cursor(
                    SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                    request_id,
                    0,
                    0,
                    std::slice::from_ref(&resp.body),
                )
                .unwrap_or_else(|_| {
                    op_query::encode_op_reply(
                        SERVER_REQ_ID.fetch_add(1, Ordering::Relaxed),
                        request_id,
                        vec![bson::doc! {
                            "ok": 0.0,
                            "errmsg": "BSONObjectTooLarge: the reply exceeds the maximum message size",
                            "code": 10334_i32,
                            "codeName": "BSONObjectTooLarge",
                        }],
                    )
                });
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
