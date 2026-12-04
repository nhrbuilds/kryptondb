//! Handshake command emulators: hello/isMaster, buildInfo, ping.

use bson::{doc, Bson, Document};

pub fn is_handshake_cmd(cmd: &str) -> bool {
    matches!(
        cmd,
        "hello" | "isMaster" | "isMasterShell" | "buildInfo" | "ping"
    )
}

/// The server's instance UUID, mongod names it in `connectionStatus`, and
/// clients use it to tell one server instance from another. It is stable for
/// the process lifetime, like mongod's.
pub fn instance_uuid() -> &'static str {
    static INSTANCE_UUID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    INSTANCE_UUID.get_or_init(|| {
        // Two random object ids give 16 random bytes; shaped into a v4 UUID.
        let mut bytes = [0u8; 16];
        bytes[..12].copy_from_slice(&bson::oid::ObjectId::new().bytes());
        bytes[12..].copy_from_slice(&bson::oid::ObjectId::new().bytes()[..4]);
        bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
        bytes[8] = (bytes[8] & 0x3f) | 0x80; // variant
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        )
    })
}

/// mongod's hello reply.
///
/// `isWritablePrimary` and `ismaster` are MUTUALLY EXCLUSIVE: `hello` answers
/// the former, the legacy `isMaster`/`ismaster`/`isMasterShell` spellings answer
/// the latter (probed 8.3.9 — see
/// `scripts/perf-campaign/results/2026-12-03/driver-shape-probe.md`). Returning
/// both tells a driver two things about the same node.
pub fn hello_response(request_has_hello_ok: bool, legacy: bool) -> Document {
    // The processId must stay stable for the process lifetime (drivers use
    // topologyVersion changes to detect restarts); the connection id is a
    // per-reply counter like mongod's.
    static PROCESS_ID: std::sync::OnceLock<bson::oid::ObjectId> = std::sync::OnceLock::new();
    static CONNECTION_COUNTER: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
    let process_id = *PROCESS_ID.get_or_init(bson::oid::ObjectId::new);
    let connection_id = CONNECTION_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut reply = doc! {
        "maxBsonObjectSize": 16777216_i32,
        // Truthful: frames larger than this close the connection as a
        // protocol error, so the handshake must not promise more than is
        // enforced (mongod 8.3.9 advertises and enforces the same 48 MB).
        "maxMessageSizeBytes": 48000000_i32,
        "maxWriteBatchSize": 100000_i32,
        "topologyVersion": {
            "processId": Bson::ObjectId(process_id),
            "counter": 0_i64
        },
        "logicalSessionTimeoutMinutes": 30_i32,
        "connectionId": Bson::Int64(connection_id as i64),
        "localTime": Bson::DateTime(bson::DateTime::now()),
        "minWireVersion": 0_i32,
        // mongod 8.3.9 advertises 28 (probed); anything lower tells drivers
        // this is a pre-5.2-era server and disables newer protocol paths.
        "maxWireVersion": 28_i32,
        "readOnly": false,
        "ok": 1.0,
    };
    // The one field that differs: mongod names it after the command that asked.
    // `hello` is the modern spelling; the legacy ones keep `ismaster`.
    if legacy {
        reply.insert("ismaster", true);
    } else {
        reply.insert("isWritablePrimary", true);
    }
    // mongod echoes helloOk only when the request carried it (probed).
    if request_has_hello_ok {
        reply.insert("helloOk", true);
    }
    reply
}

/// BuildInfo matching mongod 8.3.9's version surface for driver probing:
/// drivers read version/versionArray and refuse a server whose version
/// contradicts the advertised wire protocol (probed 8.3.9).
///
/// `sysinfo` is a STRING in mongod ("deprecated"), not a document.
pub fn buildinfo_response() -> Document {
    doc! {
        "version": "8.3.9",
        "versionArray": [8_i32, 3_i32, 9_i32, 0_i32],
        "gitVersion": "kryptondb-dev",
        "modules": [],
        "allocator": "tcmalloc-google",
        "javascriptEngine": "mozjs",
        "sysinfo": "deprecated",
        // mongod reports the OpenSSL it runs against and was built against.
        // KryptonDB links no TLS (see SECURITY.md), so both are honest
        // "not applicable" rather than a fabricated version.
        "openssl": { "running": "not applicable", "compiled": "not applicable" },
        // The build environment mongod reports is its own toolchain. KryptonDB
        // is a Rust workspace, so these name this build rather than mongod's.
        "buildEnvironment": {
            "distmod": "kryptondb",
            "distarch": std::env::consts::ARCH,
            "target_arch": std::env::consts::ARCH,
            "target_os": std::env::consts::OS,
            "cppdefines": "",
        },
        "bits": (usize::BITS as i32),
        "debug": cfg!(debug_assertions),
        "maxBsonObjectSize": 16777216_i64,
        // KryptonDB keeps everything in memory; there is no pluggable engine,
        // and `devnull` is the honest name for a store that does not persist.
        //
        // mongod 8.3.9 answers `["devnull","wiredTiger"]`. The omission is
        // DELIBERATE and must not be "fixed": claiming `wiredTiger` would tell
        // a tool that reads this field that the server has journaling,
        // checkpoints and crash durability, none of which exist here (the WAL
        // is experimental and not restart-safe). `devnull` is one of mongod's
        // own engine names, so this is already the minimum honest claim.
        // See `docs/mongodb-parity-research-9.0.md` §4a.
        "storageEngines": ["devnull"],
        "ok": 1.0,
    }
}

pub fn ping_response() -> Document {
    doc! { "ok": 1.0 }
}

pub fn generic_ok() -> Document {
    doc! { "ok": 1.0 }
}
