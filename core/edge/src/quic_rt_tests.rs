use super::*;
use crate::{Client, ClientPlaneServer, DevCA, Server};

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

#[tokio::test]
async fn pinned_spawn_runs_on_the_quic_thread() {
    let rt = PinnedRuntime::new().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    rt.spawn(Box::pin(async move {
        let _ = tx.send(std::thread::current().name().map(str::to_owned));
    }));
    assert_eq!(rx.await.unwrap().as_deref(), Some(QUIC_THREAD_NAME));
    assert_eq!(rt.spawns(), 1);
}

// The endpoint driver is spawned at listen and the connection driver on the accepted
// dial; both through this server's own PinnedRuntime.
#[tokio::test]
async fn client_plane_server_drivers_spawn_on_the_quic_runtime() {
    let ca = DevCA::generate().unwrap();
    let srv = ClientPlaneServer::new();
    srv.set_handler(Arc::new(|_method, _token, _key, payload| {
        Box::pin(async move { Ok(payload) })
    }));
    let running = srv.listen(loopback(), ca.server_tls_public().unwrap()).unwrap();
    let after_listen = running.quic_rt.spawns();
    assert!(after_listen >= 1, "the endpoint driver must spawn on the quic runtime");

    let client = crate::ClientPlaneClient::dial(running.local_addr(), "localhost", &ca.trust_anchor())
        .await
        .unwrap();
    let resp = client.call("echo", None, None, br#"{"n":1}"#).await.unwrap();
    assert_eq!(resp, br#"{"n":1}"#);
    assert!(
        running.quic_rt.spawns() > after_listen,
        "the accepted connection's driver must spawn on the quic runtime"
    );
    running.close();
}

#[tokio::test]
async fn internal_server_drivers_spawn_on_the_quic_runtime() {
    let ca = DevCA::generate().unwrap();
    let mut srv = Server::new();
    srv.handle("echo", Arc::new(|payload| Box::pin(async move { Ok(payload) })));
    let running = srv.listen(loopback(), &ca).unwrap();
    let after_listen = running.quic_rt.spawns();
    assert!(after_listen >= 1, "the endpoint driver must spawn on the quic runtime");

    let client = Client::dial(running.local_addr(), &ca).await.unwrap();
    let resp = client.call_raw("echo", br#"{"n":1}"#).await.unwrap();
    assert_eq!(resp, br#"{"n":1}"#);
    assert!(
        running.quic_rt.spawns() > after_listen,
        "the accepted connection's driver must spawn on the quic runtime"
    );
    running.close();
}

#[test]
fn ipv6_client_socket_is_dual_stack() {
    let sock = bind_udp("[::]:0".parse().unwrap(), true).unwrap();
    assert!(!socket2::SockRef::from(&sock).only_v6().unwrap());
}

#[test]
fn apply_udp_buffers_returns_the_socket_reported_sizes() {
    let sock = std::net::UdpSocket::bind(loopback()).unwrap();
    let (recv, send) = apply_udp_buffers(&sock).unwrap();
    let state = UdpSocketState::new((&sock).into()).unwrap();
    assert_eq!(recv, state.recv_buffer_size((&sock).into()).unwrap());
    assert_eq!(send, state.send_buffer_size((&sock).into()).unwrap());
    eprintln!("effective udp buffers: recv={recv} send={send} requested={UDP_BUFFER_BYTES}");
}
