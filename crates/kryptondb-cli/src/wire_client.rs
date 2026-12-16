//! Standalone clean-room OP_MSG wire client for `kryptondb-cli`.
//!
//! Speaks MongoDB Wire Protocol `OP_MSG (2013)` directly over TCP (IPv4/IPv6)
//! and Unix domain sockets using `kryptondb-protocol`, with `hello` handshake
//! negotiation, `requestID`/`responseTo` correlation, framed header validation,
//! and connect/read/write timeouts.

use std::fmt;
use std::net::Ipv6Addr;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bson::{doc, Bson, Document};
use kryptondb_core::engine::validate_db_name;
use kryptondb_protocol::header::{MsgHeader, HEADER_LEN, MAX_MESSAGE_LEN};
use kryptondb_protocol::{decode_from_bytes, OpMsg};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::Mutex;

const DEFAULT_PORT: u16 = 27017;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(30);

/// Error returned by [`WireClient`] URI parsing, transport, framing, or command execution.
#[derive(Debug, Clone)]
pub(crate) enum WireError {
    InvalidUri(String),
    Transport(String),
    Protocol(String),
    Command {
        errmsg: String,
        code: Option<i32>,
        code_name: Option<String>,
    },
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::InvalidUri(msg) => write!(f, "{msg}"),
            WireError::Transport(msg) => write!(f, "{msg}"),
            WireError::Protocol(msg) => write!(f, "wire protocol error: {msg}"),
            WireError::Command {
                errmsg,
                code,
                code_name,
            } => match (code, code_name) {
                (Some(c), Some(name)) => write!(f, "Command failed (Error {c} ({name}): {errmsg})"),
                (Some(c), None) => write!(f, "Command failed (Error {c}: {errmsg})"),
                (None, _) => write!(f, "Command failed ({errmsg})"),
            },
        }
    }
}

impl std::error::Error for WireError {}

/// One parsed target endpoint from a `mongodb://` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Endpoint {
    Tcp {
        host: String,
        port: u16,
    },
    #[cfg(unix)]
    Unix(PathBuf),
}

impl Endpoint {
    fn display_label(&self) -> String {
        match self {
            Endpoint::Tcp { host, port } => {
                if host.contains(':') {
                    format!("[{host}]:{port}")
                } else {
                    format!("{host}:{port}")
                }
            }
            #[cfg(unix)]
            Endpoint::Unix(path) => path.display().to_string(),
        }
    }
}

/// Parsed connection configuration from a `mongodb://` URI.
#[derive(Debug, Clone)]
struct ParsedUri {
    endpoints: Vec<Endpoint>,
    connect_timeout: Duration,
    io_timeout: Duration,
}

enum Transport {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(UnixStream),
}

impl Transport {
    async fn write_all_and_flush(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match self {
            Transport::Tcp(stream) => {
                stream.write_all(bytes).await?;
                stream.flush().await
            }
            #[cfg(unix)]
            Transport::Unix(stream) => {
                stream.write_all(bytes).await?;
                stream.flush().await
            }
        }
    }

    async fn read_exact(&mut self, buf: &mut [u8]) -> std::io::Result<()> {
        match self {
            Transport::Tcp(stream) => {
                stream.read_exact(buf).await?;
                Ok(())
            }
            #[cfg(unix)]
            Transport::Unix(stream) => {
                stream.read_exact(buf).await?;
                Ok(())
            }
        }
    }
}

struct Connection {
    stream: Transport,
    max_message_size_bytes: usize,
}

/// Standalone OP_MSG client for CLI management commands.
#[derive(Clone)]
pub(crate) struct WireClient {
    endpoints: Vec<Endpoint>,
    connect_timeout: Duration,
    io_timeout: Duration,
    next_request_id: Arc<AtomicI32>,
    connection: Arc<Mutex<Option<Connection>>>,
}

/// Database-scoped handle returned by [`WireClient::database`].
pub(crate) struct DatabaseHandle<'a> {
    client: &'a WireClient,
    name: String,
}

impl WireClient {
    /// Validate a `mongodb://` URI without opening a network connection.
    pub(crate) fn validate_uri(uri: &str) -> Result<(), WireError> {
        parse_uri(uri).map(|_| ())
    }

    /// Construct a client from a `mongodb://` URI.
    ///
    /// Connections are established lazily on the first command and negotiated
    /// with a `hello` handshake.
    pub(crate) fn from_uri(uri: &str) -> Result<Self, WireError> {
        let parsed = parse_uri(uri)?;
        Ok(Self {
            endpoints: parsed.endpoints,
            connect_timeout: parsed.connect_timeout,
            io_timeout: parsed.io_timeout,
            next_request_id: Arc::new(AtomicI32::new(1)),
            connection: Arc::new(Mutex::new(None)),
        })
    }

    /// Borrow a database-scoped command handle.
    pub(crate) fn database(&self, name: &str) -> DatabaseHandle<'_> {
        DatabaseHandle {
            client: self,
            name: name.to_string(),
        }
    }

    /// Execute one command against `db`, stamping `$db` and checking `ok == 1`.
    pub(crate) async fn run_command(
        &self,
        db: &str,
        mut cmd: Document,
    ) -> Result<Document, WireError> {
        cmd.insert("$db", db);
        let mut guard = self.connection.lock().await;
        if let Some(conn) = guard.as_mut() {
            match self.exchange(conn, &cmd).await {
                Ok(reply) => return check_command_ok(reply),
                Err(WireError::Transport(_)) => {
                    // Drop a stale/broken socket and try one fresh reconnect.
                    *guard = None;
                }
                Err(err) => {
                    *guard = None;
                    return Err(err);
                }
            }
        }
        let mut fresh = self.connect_and_handshake().await?;
        let res = self.exchange(&mut fresh, &cmd).await;
        match res {
            Ok(reply) => {
                *guard = Some(fresh);
                check_command_ok(reply)
            }
            Err(err) => Err(err),
        }
    }

    fn next_id(&self) -> i32 {
        let id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        if id <= 0 {
            self.next_request_id.store(2, Ordering::Relaxed);
            1
        } else {
            id
        }
    }

    async fn connect_and_handshake(&self) -> Result<Connection, WireError> {
        let mut last_err = None;
        for endpoint in &self.endpoints {
            match self.connect_one(endpoint).await {
                Ok(stream) => {
                    let mut conn = Connection {
                        stream,
                        max_message_size_bytes: MAX_MESSAGE_LEN,
                    };
                    let hello = self
                        .exchange(&mut conn, &doc! { "hello": 1_i32, "$db": "admin" })
                        .await?;
                    let hello = check_command_ok(hello)?;
                    if let Some(limit) = hello
                        .get("maxMessageSizeBytes")
                        .and_then(|v| v.as_i32().map(|n| n as i64).or_else(|| v.as_i64()))
                    {
                        if limit >= HEADER_LEN as i64 {
                            conn.max_message_size_bytes = (limit as usize).min(MAX_MESSAGE_LEN);
                        }
                    }
                    return Ok(conn);
                }
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err.unwrap_or_else(|| WireError::Transport("no endpoints in URI".into())))
    }

    async fn connect_one(&self, endpoint: &Endpoint) -> Result<Transport, WireError> {
        let label = endpoint.display_label();
        match endpoint {
            Endpoint::Tcp { host, port } => {
                let fut = TcpStream::connect((host.as_str(), *port));
                let stream = tokio::time::timeout(self.connect_timeout, fut)
                    .await
                    .map_err(|_| {
                        WireError::Transport(format!(
                            "timed out connecting to {label} after {} ms",
                            self.connect_timeout.as_millis()
                        ))
                    })?
                    .map_err(|e| {
                        WireError::Transport(format!("failed to connect to {label}: {e}"))
                    })?;
                let _ = stream.set_nodelay(true);
                Ok(Transport::Tcp(stream))
            }
            #[cfg(unix)]
            Endpoint::Unix(path) => {
                let fut = UnixStream::connect(path);
                let stream = tokio::time::timeout(self.connect_timeout, fut)
                    .await
                    .map_err(|_| {
                        WireError::Transport(format!(
                            "timed out connecting to unix socket {label} after {} ms",
                            self.connect_timeout.as_millis()
                        ))
                    })?
                    .map_err(|e| {
                        WireError::Transport(format!(
                            "failed to connect to unix socket {label}: {e}"
                        ))
                    })?;
                Ok(Transport::Unix(stream))
            }
        }
    }

    async fn exchange(&self, conn: &mut Connection, cmd: &Document) -> Result<Document, WireError> {
        let request_id = self.next_id();
        let msg = OpMsg::with_body(cmd.clone(), request_id, 0);
        let wire = msg
            .try_encode_to_bytes()
            .map_err(|e| WireError::Protocol(format!("encode OP_MSG: {e}")))?;
        if wire.len() > conn.max_message_size_bytes {
            return Err(WireError::Protocol(format!(
                "encoded request ({} bytes) exceeds negotiated maxMessageSizeBytes ({})",
                wire.len(),
                conn.max_message_size_bytes
            )));
        }

        tokio::time::timeout(self.io_timeout, conn.stream.write_all_and_flush(&wire))
            .await
            .map_err(|_| {
                WireError::Transport(format!(
                    "timed out writing request after {} ms",
                    self.io_timeout.as_millis()
                ))
            })?
            .map_err(|e| WireError::Transport(format!("write failed: {e}")))?;

        let mut hdr_bytes = [0u8; HEADER_LEN];
        tokio::time::timeout(self.io_timeout, conn.stream.read_exact(&mut hdr_bytes))
            .await
            .map_err(|_| {
                WireError::Transport(format!(
                    "timed out reading response header after {} ms",
                    self.io_timeout.as_millis()
                ))
            })?
            .map_err(|e| WireError::Transport(format!("read header failed: {e}")))?;

        let header = MsgHeader::parse(&hdr_bytes)
            .map_err(|e| WireError::Protocol(format!("invalid response header: {e}")))?;
        let total_len = header.message_length as usize;
        if total_len > conn.max_message_size_bytes {
            return Err(WireError::Protocol(format!(
                "response frame ({total_len} bytes) exceeds maxMessageSizeBytes ({})",
                conn.max_message_size_bytes
            )));
        }

        let mut frame = vec![0u8; total_len];
        frame[..HEADER_LEN].copy_from_slice(&hdr_bytes);
        if total_len > HEADER_LEN {
            tokio::time::timeout(
                self.io_timeout,
                conn.stream.read_exact(&mut frame[HEADER_LEN..]),
            )
            .await
            .map_err(|_| {
                WireError::Transport(format!(
                    "timed out reading response body after {} ms",
                    self.io_timeout.as_millis()
                ))
            })?
            .map_err(|e| WireError::Transport(format!("read body failed: {e}")))?;
        }

        let reply = decode_from_bytes(&frame)
            .map_err(|e| WireError::Protocol(format!("decode OP_MSG reply: {e}")))?;
        if reply.response_to != request_id {
            return Err(WireError::Protocol(format!(
                "responseTo mismatch: expected {request_id}, got {}",
                reply.response_to
            )));
        }
        Ok(reply.body)
    }
}

impl DatabaseHandle<'_> {
    pub(crate) async fn run_command(&self, cmd: Document) -> Result<Document, WireError> {
        self.client.run_command(&self.name, cmd).await
    }
}

fn check_command_ok(reply: Document) -> Result<Document, WireError> {
    let ok = match reply.get("ok") {
        Some(Bson::Double(v)) => *v == 1.0,
        Some(Bson::Int32(v)) => *v == 1,
        Some(Bson::Int64(v)) => *v == 1,
        _ => false,
    };
    if ok {
        Ok(reply)
    } else {
        let errmsg = reply
            .get_str("errmsg")
            .unwrap_or("server returned ok: 0")
            .to_string();
        let code = reply.get("code").and_then(|v| {
            v.as_i32()
                .or_else(|| v.as_i64().and_then(|n| i32::try_from(n).ok()))
        });
        let code_name = reply.get_str("codeName").ok().map(str::to_string);
        Err(WireError::Command {
            errmsg,
            code,
            code_name,
        })
    }
}

fn parse_uri(uri: &str) -> Result<ParsedUri, WireError> {
    if uri.is_empty() {
        return Err(WireError::InvalidUri("URI cannot be empty".into()));
    }
    if uri
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(WireError::InvalidUri(
            "URI must not contain whitespace or control characters".into(),
        ));
    }
    let (scheme, rest) = uri
        .split_once("://")
        .ok_or_else(|| WireError::InvalidUri("URI must begin with mongodb://".into()))?;
    if scheme.eq_ignore_ascii_case("mongodb+srv") {
        return Err(WireError::InvalidUri(
            "mongodb+srv:// URIs are not supported; use a direct mongodb://host[:port] URI".into(),
        ));
    }
    if !scheme.eq_ignore_ascii_case("mongodb") {
        return Err(WireError::InvalidUri(format!(
            "unsupported URI scheme '{scheme}'; expected mongodb"
        )));
    }

    let (location, query) = match rest.split_once('?') {
        Some((loc, q)) => (loc, Some(q)),
        None => (rest, None),
    };
    let (authority, db_path) = match location.split_once('/') {
        Some((auth, path)) => (auth, Some(path)),
        None => (location, None),
    };
    if authority.is_empty() {
        return Err(WireError::InvalidUri("URI must include a host".into()));
    }
    if let Some(path) = db_path {
        if path.contains('/') {
            return Err(WireError::InvalidUri(
                "URI may contain at most one database path segment".into(),
            ));
        }
        if !path.is_empty() {
            let decoded_db = percent_decode(path)?;
            validate_db_name(&decoded_db).map_err(|e| {
                WireError::InvalidUri(format!("invalid database name '{decoded_db}': {e}"))
            })?;
        }
    }

    // Optional userinfo before the last `@` in authority.
    let hosts_part = match authority.rsplit_once('@') {
        Some((userinfo, hosts)) => {
            if userinfo.is_empty() {
                return Err(WireError::InvalidUri("empty userinfo before '@'".into()));
            }
            if userinfo.contains('@') {
                return Err(WireError::InvalidUri("unescaped '@' in userinfo".into()));
            }
            let _ = percent_decode(userinfo)?;
            hosts
        }
        None => authority,
    };
    if hosts_part.is_empty() {
        return Err(WireError::InvalidUri("URI must include a host".into()));
    }

    let mut endpoints = Vec::new();
    for raw_host in hosts_part.split(',') {
        endpoints.push(parse_host_entry(raw_host)?);
    }

    let mut connect_timeout = DEFAULT_CONNECT_TIMEOUT;
    let mut io_timeout = DEFAULT_IO_TIMEOUT;
    if let Some(q) = query {
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (key, val) = pair.split_once('=').ok_or_else(|| {
                WireError::InvalidUri(format!(
                    "malformed query option '{pair}'; expected key=value"
                ))
            })?;
            if key.is_empty() {
                return Err(WireError::InvalidUri("empty query option name".into()));
            }
            let _ = percent_decode(key)?;
            let decoded_val = percent_decode(val)?;
            if key.eq_ignore_ascii_case("connectTimeoutMS")
                || key.eq_ignore_ascii_case("serverSelectionTimeoutMS")
            {
                let ms: u64 = decoded_val.parse().map_err(|_| {
                    WireError::InvalidUri(format!(
                        "invalid {key} value '{decoded_val}': expected non-negative integer milliseconds"
                    ))
                })?;
                if ms > 0 {
                    connect_timeout = Duration::from_millis(ms);
                }
            } else if key.eq_ignore_ascii_case("socketTimeoutMS") {
                let ms: u64 = decoded_val.parse().map_err(|_| {
                    WireError::InvalidUri(format!(
                        "invalid {key} value '{decoded_val}': expected non-negative integer milliseconds"
                    ))
                })?;
                if ms > 0 {
                    io_timeout = Duration::from_millis(ms);
                }
            }
        }
    }

    Ok(ParsedUri {
        endpoints,
        connect_timeout,
        io_timeout,
    })
}

fn parse_host_entry(raw: &str) -> Result<Endpoint, WireError> {
    if raw.is_empty() {
        return Err(WireError::InvalidUri("empty host entry in URI".into()));
    }
    if let Some(after_open) = raw.strip_prefix('[') {
        let Some((ip_str, rest)) = after_open.split_once(']') else {
            return Err(WireError::InvalidUri(format!(
                "unterminated IPv6 literal '{raw}'"
            )));
        };
        let ip: Ipv6Addr = ip_str
            .parse()
            .map_err(|_| WireError::InvalidUri(format!("invalid IPv6 address '[{ip_str}]'")))?;
        let port = if rest.is_empty() {
            DEFAULT_PORT
        } else if let Some(port_str) = rest.strip_prefix(':') {
            parse_port(port_str)?
        } else {
            return Err(WireError::InvalidUri(format!(
                "unexpected characters after IPv6 literal in '{raw}'"
            )));
        };
        return Ok(Endpoint::Tcp {
            host: ip.to_string(),
            port,
        });
    }
    if raw.contains('[') || raw.contains(']') {
        return Err(WireError::InvalidUri(format!(
            "misplaced bracket in host '{raw}'"
        )));
    }

    // Percent-encoded Unix domain socket path (e.g. %2Ftmp%2Fkryptondb.sock).
    let decoded = percent_decode(raw)?;
    if decoded.contains('/') || decoded.ends_with(".sock") {
        if decoded.contains('\0') {
            return Err(WireError::InvalidUri(
                "Unix socket path must not contain NUL bytes".into(),
            ));
        }
        #[cfg(unix)]
        {
            return Ok(Endpoint::Unix(PathBuf::from(decoded)));
        }
        #[cfg(not(unix))]
        {
            return Err(WireError::InvalidUri(
                "Unix domain socket URIs are only supported on Unix platforms".into(),
            ));
        }
    }

    let (host, port) = match decoded.split_once(':') {
        Some((h, p)) => {
            if p.contains(':') {
                return Err(WireError::InvalidUri(format!(
                    "IPv6 address '{decoded}' must be enclosed in brackets"
                )));
            }
            (h, parse_port(p)?)
        }
        None => (decoded.as_str(), DEFAULT_PORT),
    };
    if host.is_empty() {
        return Err(WireError::InvalidUri("empty host name in URI".into()));
    }
    if host.bytes().any(|b| {
        b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b'/' | b'\\' | b'@')
    }) {
        return Err(WireError::InvalidUri(format!("invalid host '{host}'")));
    }
    Ok(Endpoint::Tcp {
        host: host.to_string(),
        port,
    })
}

fn parse_port(s: &str) -> Result<u16, WireError> {
    if s.is_empty() {
        return Err(WireError::InvalidUri("empty port number in URI".into()));
    }
    let port: u16 = s
        .parse()
        .map_err(|_| WireError::InvalidUri(format!("invalid port '{s}' in URI")))?;
    if port == 0 {
        return Err(WireError::InvalidUri(
            "port must be between 1 and 65535".into(),
        ));
    }
    Ok(port)
}

fn percent_decode(input: &str) -> Result<String, WireError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(WireError::InvalidUri(format!(
                    "truncated percent-escape in '{input}'"
                )));
            }
            let hi = hex_val(bytes[i + 1]).ok_or_else(|| {
                WireError::InvalidUri(format!("invalid percent-escape in '{input}'"))
            })?;
            let lo = hex_val(bytes[i + 2]).ok_or_else(|| {
                WireError::InvalidUri(format!("invalid percent-escape in '{input}'"))
            })?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| WireError::InvalidUri(format!("non-UTF-8 percent-encoded string '{input}'")))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tcp_ipv4_ipv6_userinfo_and_timeouts() {
        let p = parse_uri("mongodb://127.0.0.1:27017").unwrap();
        assert_eq!(
            p.endpoints,
            vec![Endpoint::Tcp {
                host: "127.0.0.1".into(),
                port: 27017
            }]
        );

        let p = parse_uri("mongodb://localhost").unwrap();
        assert_eq!(
            p.endpoints,
            vec![Endpoint::Tcp {
                host: "localhost".into(),
                port: 27017
            }]
        );

        let p = parse_uri(
            "mongodb://user:pass@[::1]:27018/app_db?serverSelectionTimeoutMS=1500&socketTimeoutMS=4000",
        )
        .unwrap();
        assert_eq!(
            p.endpoints,
            vec![Endpoint::Tcp {
                host: "::1".into(),
                port: 27018
            }]
        );
        assert_eq!(p.connect_timeout, Duration::from_millis(1500));
        assert_eq!(p.io_timeout, Duration::from_millis(4000));

        let p =
            parse_uri("mongodb://127.0.0.1:27017,127.0.0.1:27018/?directConnection=true").unwrap();
        assert_eq!(p.endpoints.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn parses_percent_encoded_unix_socket_uri() {
        let p = parse_uri("mongodb://%2Ftmp%2Fkryptondb.sock/mydb?connectTimeoutMS=2500").unwrap();
        assert_eq!(
            p.endpoints,
            vec![Endpoint::Unix(PathBuf::from("/tmp/kryptondb.sock"))]
        );
        assert_eq!(p.connect_timeout, Duration::from_millis(2500));
    }

    #[test]
    fn rejects_invalid_uris() {
        for bad in [
            "",
            "http://127.0.0.1:27017",
            "mongodb+srv://cluster.example.com",
            "mongodb://",
            "mongodb:///db",
            "mongodb://127.0.0.1:0",
            "mongodb://127.0.0.1:99999",
            "mongodb://127.0.0.1:abc",
            "mongodb://127.0.0.1:",
            "mongodb://[::1:27017",
            "mongodb://::1:27017",
            "mongodb://127.0.0.1/a/b",
            "mongodb://127.0.0.1/bad.db",
            "mongodb://127.0.0.1/?broken_option",
            "mongodb://127.0.0.1/?connectTimeoutMS=nope",
            "mongodb://%2",
            "mongodb://%ZZ",
            "mongodb://@127.0.0.1:27017",
            "mongodb://127.0.0.1:27017 extra",
        ] {
            assert!(
                WireClient::validate_uri(bad).is_err(),
                "expected URI '{bad}' to be rejected"
            );
        }
    }

    /// Side-by-side e2e parity test comparing our standalone `WireClient`
    /// against the official `mongodb` dev-dependency client across every
    /// command the shipped CLI runs, over both TCP and Unix domain sockets.
    #[tokio::test]
    async fn e2e_parity_with_official_mongodb_client_tcp_and_uds() {
        use kryptondb_core::Engine;
        use kryptondb_server::{Server, ServerOptions};
        use std::net::SocketAddr;

        let engine = Arc::new(Engine::new());
        engine
            .insert_documents("tpl", "items", vec![doc! { "_id": 1_i32, "v": "hello" }])
            .unwrap();

        #[cfg(unix)]
        let sock_path = std::env::temp_dir().join(format!("kdb-wc-{}.sock", std::process::id()));
        #[cfg(unix)]
        let _ = std::fs::remove_file(&sock_path);
        #[cfg(unix)]
        let sock_opt = Some(sock_path.clone());
        #[cfg(not(unix))]
        let sock_opt = None;

        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let server = Server::bind(engine, Some(addr), sock_opt, ServerOptions::default())
            .expect("bind test server");
        let tcp_addr = server.tcp_addr().expect("tcp addr");
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let serve_task = tokio::spawn(async move {
            server
                .serve(async move {
                    let _ = rx.await;
                })
                .await;
        });

        let tcp_uri = format!("mongodb://{tcp_addr}/?serverSelectionTimeoutMS=3000");
        let wire = WireClient::from_uri(&tcp_uri).expect("wire client");
        let official = mongodb::Client::with_uri_str(&tcp_uri)
            .await
            .expect("official client");

        // 1. ping
        let w = wire
            .database("admin")
            .run_command(doc! { "ping": 1 })
            .await
            .unwrap();
        let o = official
            .database("admin")
            .run_command(doc! { "ping": 1 })
            .await
            .unwrap();
        assert_eq!(w.get("ok"), o.get("ok"));

        // 2. listDatabases
        let w = wire
            .database("admin")
            .run_command(doc! { "listDatabases": 1 })
            .await
            .unwrap();
        let o = official
            .database("admin")
            .run_command(doc! { "listDatabases": 1 })
            .await
            .unwrap();
        assert_eq!(w.get("databases"), o.get("databases"));

        // 3. runtimeStatus & listForks
        let w_st = wire
            .database("admin")
            .run_command(doc! { "runtimeStatus": 1 })
            .await
            .unwrap();
        let o_st = official
            .database("admin")
            .run_command(doc! { "runtimeStatus": 1 })
            .await
            .unwrap();
        assert_eq!(w_st.get("sealedDatabases"), o_st.get("sealedDatabases"));

        let w_lf = wire
            .database("admin")
            .run_command(doc! { "listForks": 1 })
            .await
            .unwrap();
        let o_lf = official
            .database("admin")
            .run_command(doc! { "listForks": 1 })
            .await
            .unwrap();
        assert_eq!(w_lf.get("forks"), o_lf.get("forks"));

        // 4. forkDatabase (with ttlMillis & graceMillis)
        let w_fork = wire
            .database("admin")
            .run_command(doc! {
                "forkDatabase": "tpl",
                "as": "branch_wire",
                "ttlMillis": 60_000_i64,
                "graceMillis": 5_000_i64,
            })
            .await
            .unwrap();
        let o_fork = official
            .database("admin")
            .run_command(doc! {
                "forkDatabase": "tpl",
                "as": "branch_official",
                "ttlMillis": 60_000_i64,
                "graceMillis": 5_000_i64,
            })
            .await
            .unwrap();
        assert_eq!(w_fork.get("ok"), o_fork.get("ok"));

        // 5. create & drop collection
        wire.database("branch_wire")
            .run_command(doc! { "create": "probe" })
            .await
            .unwrap();
        official
            .database("branch_official")
            .run_command(doc! { "create": "probe" })
            .await
            .unwrap();
        let w_drop_c = wire
            .database("branch_wire")
            .run_command(doc! { "drop": "probe" })
            .await
            .unwrap();
        let o_drop_c = official
            .database("branch_official")
            .run_command(doc! { "drop": "probe" })
            .await
            .unwrap();
        assert_eq!(w_drop_c.get("dropped"), o_drop_c.get("dropped"));

        // 6. sealDatabase + error parity on dropping sealed db (code 13)
        let w_seal = wire
            .database("admin")
            .run_command(doc! { "sealDatabase": "tpl" })
            .await
            .unwrap();
        assert_eq!(w_seal.get_bool("sealed").ok(), Some(true));
        let w_err = wire
            .database("tpl")
            .run_command(doc! { "dropDatabase": 1 })
            .await
            .unwrap_err();
        let o_err = official
            .database("tpl")
            .run_command(doc! { "dropDatabase": 1 })
            .await
            .unwrap_err();
        match w_err {
            WireError::Command { code: Some(13), .. } => {}
            other => panic!("expected code 13 Command error, got {other:?}"),
        }
        assert!(
            format!("{o_err}").contains("13")
                || format!("{o_err}").to_lowercase().contains("sealed")
        );

        // 7. Error reply parity: unknown command (code 59) & missing fork source
        let w_unk = wire
            .database("admin")
            .run_command(doc! { "definitelyNotACommand": 1 })
            .await
            .unwrap_err();
        assert!(matches!(w_unk, WireError::Command { code: Some(59), .. }));
        let o_unk = official
            .database("admin")
            .run_command(doc! { "definitelyNotACommand": 1 })
            .await;
        assert!(o_unk.is_err());

        // 8. endSessionsForDatabase & dropDatabase
        wire.database("admin")
            .run_command(doc! { "endSessionsForDatabase": "branch_wire" })
            .await
            .unwrap();
        let w_drop_db = wire
            .database("branch_wire")
            .run_command(doc! { "dropDatabase": 1 })
            .await
            .unwrap();
        let o_drop_db = official
            .database("branch_official")
            .run_command(doc! { "dropDatabase": 1 })
            .await
            .unwrap();
        assert_eq!(w_drop_db, o_drop_db);

        // 9. Unix domain socket parity (percent-encoded URI)
        #[cfg(unix)]
        {
            let encoded = sock_path.to_str().unwrap().replace('/', "%2F");
            let uds_uri = format!("mongodb://{encoded}/?serverSelectionTimeoutMS=3000");
            let wire_uds = WireClient::from_uri(&uds_uri).expect("uds wire client");
            let official_uds = mongodb::Client::with_uri_str(&uds_uri)
                .await
                .expect("uds official client");
            let w_u = wire_uds
                .database("admin")
                .run_command(doc! { "listDatabases": 1 })
                .await
                .unwrap();
            let o_u = official_uds
                .database("admin")
                .run_command(doc! { "listDatabases": 1 })
                .await
                .unwrap();
            assert_eq!(w_u.get("databases"), o_u.get("databases"));
            drop(wire_uds);
            official_uds.shutdown().await;
        }

        drop(wire);
        official.shutdown().await;
        let _ = tx.send(());
        let _ = serve_task.await;
        #[cfg(unix)]
        let _ = std::fs::remove_file(&sock_path);
    }
}
