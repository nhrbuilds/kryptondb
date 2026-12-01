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

pub fn hello_response(request_has_hello_ok: bool) -> Document {
    // The processId must stay stable for the process lifetime (drivers use
    // topologyVersion changes to detect restarts); the connection id is a
    // per-reply counter like mongod's.
    static PROCESS_ID: std::sync::OnceLock<bson::oid::ObjectId> = std::sync::OnceLock::new();
    static CONNECTION_COUNTER: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
    let process_id = *PROCESS_ID.get_or_init(bson::oid::ObjectId::new);
    let connection_id = CONNECTION_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut reply = doc! {
        "isWritablePrimary": true,
        // Legacy shells and old drivers look for the boolean form.
        "ismaster": true,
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
    // mongod echoes helloOk only when the request carried it (probed).
    if request_has_hello_ok {
        reply.insert("helloOk", true);
    }
    reply
}

/// BuildInfo matching mongod 8.3.9's version surface for driver probing:
/// drivers read version/versionArray and refuse a server whose version
/// contradicts the advertised wire protocol (probed 8.3.9).
pub fn buildinfo_response() -> Document {
    doc! {
        "version": "8.3.9",
        "versionArray": [8_i32, 3_i32, 9_i32, 0_i32],
        "gitVersion": "kryptondb-dev",
        "modules": [],
        "allocator": "tcmalloc-google",
        "javascriptEngine": "mozjs",
        "sysinfo": { "deprecated": true },
        "ok": 1.0,
    }
}

pub fn ping_response() -> Document {
    doc! { "ok": 1.0 }
}

pub fn generic_ok() -> Document {
    doc! { "ok": 1.0 }
}
