//! The configured connection budget is shared by every enabled listener.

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

    // The UDS listener must reject this second connection promptly. If each
    // listener creates its own semaphore, it remains open and this times out.
    let mut uds = tokio::net::UnixStream::connect(&socket).await.unwrap();
    let mut byte = [0; 1];
    let read = tokio::time::timeout(Duration::from_secs(2), uds.read(&mut byte))
        .await
        .expect("over-limit UDS connection stayed open");
    assert_eq!(read.unwrap(), 0, "over-limit connection should be closed");

    drop(uds);
    let _ = stop_tx.send(());
    let shutdown_read = tokio::time::timeout(Duration::from_secs(2), tcp.read(&mut byte))
        .await
        .expect("active TCP connection did not close during shutdown");
    assert_eq!(shutdown_read.unwrap(), 0);
    drop(tcp);
    server_task.await.unwrap();
    assert!(!socket.exists(), "server shutdown removes its UDS path");
}
