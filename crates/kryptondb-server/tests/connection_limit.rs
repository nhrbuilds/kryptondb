//! The configured connection budget is shared by every enabled listener, and
//! a connection over the budget is refused with a MongoDB-shaped error.

#[cfg(unix)]
#[tokio::test]
async fn tcp_and_uds_share_one_connection_limit() {
    use std::sync::Arc;
    use std::time::Duration;

    use kryptondb_core::Engine;
    use kryptondb_server::{Server, ServerOptions};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let socket = std::env::temp_dir().join(format!("kryptondb-cap-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&socket);
    let options = ServerOptions {
        max_connections: 1,
        // The wait is short here so the test does not wait out the default.
        connection_wait: Duration::from_millis(200),
        ..ServerOptions::default()
    };
    let server = Server::bind(
        Arc::new(Engine::new()),
        Some("127.0.0.1:0".parse().unwrap()),
        Some(socket.clone()),
        options,
    )
    .expect("bind server");
    let addr = server.tcp_addr().unwrap();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));

    // Complete a handshake over TCP so the first connection is known to hold
    // the sole permit while it remains idle waiting for its next request.
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let hello = kryptondb_protocol::op_msg::encode_to_bytes(&kryptondb_protocol::OpMsg::with_body(
        bson::doc! { "hello": 1, "$db": "admin" },
        7,
        0,
    ));
    tcp.write_all(&hello).await.unwrap();
    let mut header = [0; 4];
    tokio::time::timeout(Duration::from_secs(2), tcp.read_exact(&mut header))
        .await
        .expect("TCP handshake timed out")
        .unwrap();
    let reply_len = i32::from_le_bytes(header) as usize;
    assert!(reply_len >= 16);
    let mut reply = vec![0; reply_len - 4];
    tcp.read_exact(&mut reply).await.unwrap();

    // The UDS listener must refuse this second connection: the budget is
    // one connection, shared by every listener. The refusal is a
    // MongoDB-shaped error, not a closed socket.
    let mut uds = tokio::net::UnixStream::connect(&socket).await.unwrap();
    uds.write_all(&hello).await.unwrap();
    let mut header = [0; 4];
    tokio::time::timeout(Duration::from_secs(5), uds.read_exact(&mut header))
        .await
        .expect("over-limit UDS connection was not refused")
        .unwrap();
    let reply_len = i32::from_le_bytes(header) as usize;
    assert!(reply_len >= 16);
    let mut reply = vec![0; reply_len - 4];
    uds.read_exact(&mut reply).await.unwrap();
    let mut frame = Vec::new();
    frame.extend_from_slice(&header);
    frame.extend_from_slice(&reply);
    let decoded =
        kryptondb_protocol::op_msg::decode_from_bytes(&frame).expect("the refusal is a frame");
    let body = decoded.body;
    assert_eq!(
        body.get_f64("ok"),
        Ok(0.0),
        "the refusal is an error: {body:?}"
    );
    assert_eq!(body.get_i32("code"), Ok(24), "mongod's shape: {body:?}");
    assert!(
        body.get_str("errmsg").is_ok(),
        "the error carries a message"
    );
    // The reply answers the request that was sent: `response_to` carries the
    // request's id, or the driver rejects it as a protocol error.
    assert_eq!(
        decoded.response_to, 7,
        "the refusal answers the request that was sent"
    );

    drop(uds);
    let _ = stop_tx.send(());
    let mut byte = [0; 1];
    let shutdown_read = tokio::time::timeout(Duration::from_secs(2), tcp.read(&mut byte))
        .await
        .expect("active TCP connection did not close during shutdown");
    assert_eq!(shutdown_read.unwrap(), 0);
    drop(tcp);
    server_task.await.unwrap();
    assert!(!socket.exists(), "server shutdown removes its UDS path");
}

/// A connection over the budget WAITS: it is served as soon as the
/// connection ahead of it closes. A burst of branch creations is a queue,
/// not a failure.
#[cfg(unix)]
#[tokio::test]
async fn a_connection_over_the_budget_waits_for_a_permit() {
    use std::sync::Arc;
    use std::time::Duration;

    use kryptondb_core::Engine;
    use kryptondb_server::{Server, ServerOptions};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let options = ServerOptions {
        max_connections: 1,
        connection_wait: Duration::from_secs(10),
        ..ServerOptions::default()
    };
    let server = Server::bind(
        Arc::new(Engine::new()),
        Some("127.0.0.1:0".parse().unwrap()),
        None,
        options,
    )
    .expect("bind server");
    let addr = server.tcp_addr().unwrap();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));

    let hello = kryptondb_protocol::op_msg::encode_to_bytes(&kryptondb_protocol::OpMsg::with_body(
        bson::doc! { "hello": 1, "$db": "admin" },
        11,
        0,
    ));

    // The first connection takes the only permit.
    let mut first = tokio::net::TcpStream::connect(addr).await.unwrap();
    first.write_all(&hello).await.unwrap();
    let mut header = [0; 4];
    first.read_exact(&mut header).await.unwrap();
    let reply_len = i32::from_le_bytes(header) as usize;
    let mut reply = vec![0; reply_len - 4];
    first.read_exact(&mut reply).await.unwrap();

    // The second connection cannot have a permit yet, so it waits.
    let mut second = tokio::net::TcpStream::connect(addr).await.unwrap();
    second.write_all(&hello).await.unwrap();
    let mut second_header = [0; 4];
    let read = tokio::time::timeout(
        Duration::from_millis(500),
        second.read_exact(&mut second_header),
    )
    .await;
    assert!(
        read.is_err(),
        "the second connection must wait, not answer and not be dropped"
    );

    // The first connection closes: the permit frees, and the waiting
    // connection is served.
    drop(first);
    tokio::time::timeout(
        Duration::from_secs(5),
        second.read_exact(&mut second_header),
    )
    .await
    .expect("the queued connection was never served")
    .unwrap();
    let reply_len = i32::from_le_bytes(second_header) as usize;
    let mut reply = vec![0; reply_len - 4];
    second.read_exact(&mut reply).await.unwrap();
    let mut frame = Vec::new();
    frame.extend_from_slice(&second_header);
    frame.extend_from_slice(&reply);
    let body = kryptondb_protocol::op_msg::decode_from_bytes(&frame)
        .expect("the reply is a frame")
        .body;
    assert_eq!(
        body.get_f64("ok"),
        Ok(1.0),
        "the queued connection gets its handshake, not an error: {body:?}"
    );

    drop(second);
    let _ = stop_tx.send(());
    server_task.await.unwrap();
}
