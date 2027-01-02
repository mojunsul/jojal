//! 인터넷에 연 서버를 한 사람이 막아 버리지 못하는지 실제 접속으로 본다 (#128).
//!
//! 이 컴퓨터에서 붙으므로 모두 집 안 주소다. 인터넷 주소는 Cloudflare Tunnel이 적어 주는 헤더로 흉내 낸다.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jojal_protocol::wire::{join_signing_bytes, ClientMessage, ErrorCode, ServerMessage};
use jojal_protocol::{Envelope, Identity, Revocation, PROTOCOL_VERSION};
use jojal_signaling::{serve, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn start(config: ServerConfig) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, config));
    addr.to_string()
}

/// `from`의 주소로 터널을 거쳐 온 것처럼 접속한다.
async fn visit(addr: &str, from: &str) -> Result<(Ws, String), Error> {
    let mut request = format!("ws://{addr}").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("CF-Connecting-IP", from.parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(request).await?;
    match recv(&mut ws).await {
        ServerMessage::Challenge { nonce, .. } => Ok((ws, nonce)),
        other => panic!("challenge가 먼저 와야 함: {other:?}"),
    }
}

async fn recv(ws: &mut Ws) -> ServerMessage {
    loop {
        let msg = timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("서버 응답 시간 초과")
            .expect("연결 닫힘")
            .unwrap();
        if let Message::Text(t) = msg {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

async fn send(ws: &mut Ws, msg: &ClientMessage) {
    ws.send(Message::text(serde_json::to_string(msg).unwrap()))
        .await
        .unwrap();
}

async fn join(addr: &str, id: &Identity) -> Ws {
    let (mut ws, nonce) = visit(addr, "203.0.113.1").await.unwrap();
    let peer = id.public_key();
    let join = ClientMessage::Join {
        protocol: PROTOCOL_VERSION,
        room: "방".into(),
        peer,
        signature: id.sign(&join_signing_bytes(&nonce, "방", &peer)),
        resume: false,
    };
    send(&mut ws, &join).await;
    assert!(matches!(recv(&mut ws).await, ServerMessage::Welcome { .. }));
    ws
}

fn refused(result: Result<(Ws, String), Error>) -> bool {
    matches!(result, Err(Error::Http(r)) if r.status() == 429)
}

fn tunnel() -> ServerConfig {
    ServerConfig {
        cloudflare_tunnel: true,
        per_address_connections: 2,
        ..ServerConfig::default()
    }
}

/// 서버가 이 접속을 끊을 때까지 기다린다.
async fn closes(tcp: &mut TcpStream) -> bool {
    let mut buf = [0u8; 1024];
    timeout(Duration::from_secs(5), async {
        while matches!(tcp.read(&mut buf).await, Ok(n) if n > 0) {}
    })
    .await
    .is_ok()
}

#[tokio::test]
async fn silent_connections_are_closed_and_free_their_place() {
    let addr = start(ServerConfig {
        max_connections: 2,
        join_timeout: Duration::from_millis(300),
        ..ServerConfig::default()
    })
    .await;
    // 자리 둘과 거절될 자리 하나를 아무 말 없이 잡는다. 하나는 인사를 하다 만다.
    let mut idle = vec![];
    for _ in 0..3 {
        idle.push(TcpStream::connect(&addr).await.unwrap());
    }
    idle[1]
        .write_all(b"GET / HTTP/1.1\r\nHost: a")
        .await
        .unwrap();
    for tcp in &mut idle {
        assert!(closes(tcp).await, "가만히 있는 접속을 끊지 않음");
    }
    let id = Identity::generate().unwrap();
    join(&addr, &id).await;
}

#[tokio::test]
async fn a_peer_that_never_reads_is_dropped() {
    let addr = start(ServerConfig {
        send_timeout: Duration::from_millis(500),
        messages_per_second: 100_000.0,
        message_burst: 100_000.0,
        ..ServerConfig::default()
    })
    .await;
    let (stuck, sender) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let _never_reads = join(&addr, &stuck).await;
    let mut ws = join(&addr, &sender).await;
    let big = ClientMessage::Relay {
        to: stuck.public_key(),
        envelope: Envelope {
            payload: "x".repeat(60 * 1024),
            signature: String::new(),
        },
    };
    let left = ServerMessage::PeerLeft {
        peer: stuck.public_key(),
        lost: true,
    };
    let dropped = timeout(Duration::from_secs(20), async {
        loop {
            send(&mut ws, &big).await;
            if let Ok(msg) = timeout(Duration::from_millis(2), recv(&mut ws)).await {
                if msg == left {
                    return;
                }
            }
        }
    });
    assert!(dropped.await.is_ok(), "받지 않는 사람이 방에 남아 있음");
}

#[tokio::test]
async fn one_address_cannot_take_every_place() {
    let addr = start(tunnel()).await;
    let _a = visit(&addr, "203.0.113.1").await.unwrap();
    let b = visit(&addr, "203.0.113.1").await.unwrap();
    assert!(refused(visit(&addr, "203.0.113.1").await), "셋째는 거절");
    let _other = visit(&addr, "203.0.113.2").await.unwrap();
    // 나가면 자리가 난다.
    drop(b);
    let again = timeout(Duration::from_secs(5), async {
        while refused(visit(&addr, "203.0.113.1").await) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    assert!(again.await.is_ok());
}

#[tokio::test]
async fn the_header_is_ignored_without_the_tunnel_setting() {
    let addr = start(ServerConfig {
        cloudflare_tunnel: false,
        ..tunnel()
    })
    .await;
    let mut all = vec![];
    for _ in 0..5 {
        all.push(visit(&addr, "203.0.113.1").await.unwrap());
    }
}

async fn revoke(addr: &str, from: &str) -> ServerMessage {
    let (mut ws, _) = visit(addr, from).await.unwrap();
    let id = Identity::generate().unwrap();
    let revocation = Revocation::create(&id, 1);
    send(&mut ws, &ClientMessage::Revoke { revocation }).await;
    recv(&mut ws).await
}

fn accepted(reply: &ServerMessage) -> bool {
    matches!(reply, ServerMessage::Revoked { .. })
}

fn slow_down(reply: &ServerMessage) -> bool {
    matches!(reply, ServerMessage::Error { code, .. } if *code == ErrorCode::RateLimited)
}

#[tokio::test]
async fn one_address_cannot_fill_the_revocation_list() {
    let addr = start(tunnel()).await;
    let mut replies = vec![];
    for _ in 0..8 {
        replies.push(revoke(&addr, "203.0.113.1").await);
    }
    assert!(replies[..5].iter().all(accepted), "{replies:?}");
    assert!(replies[5..].iter().all(slow_down), "{replies:?}");
    assert!(accepted(&revoke(&addr, "203.0.113.2").await));

    // 방에 들어간 뒤에 보내도 같은 상한을 쓴다.
    let id = Identity::generate().unwrap();
    let mut ws = join(&addr, &id).await;
    let revocation = Revocation::create(&Identity::generate().unwrap(), 1);
    send(&mut ws, &ClientMessage::Revoke { revocation }).await;
    assert!(slow_down(&recv(&mut ws).await));
}

#[tokio::test]
async fn the_revocation_list_has_a_size_limit() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("revoked.txt");
    let addr = start(ServerConfig {
        max_revoked: 2,
        revoked_file: Some(file.clone()),
        ..ServerConfig::default()
    })
    .await;
    for _ in 0..2 {
        assert!(accepted(&revoke(&addr, "203.0.113.1").await));
    }
    let full = revoke(&addr, "203.0.113.1").await;
    assert!(matches!(full, ServerMessage::Error { .. }), "{full:?}");
    assert_eq!(std::fs::read_to_string(&file).unwrap().lines().count(), 2);
}
