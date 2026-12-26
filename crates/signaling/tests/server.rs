//! 시그널링 서버를 실제 웹소켓으로 두드려 보는 테스트.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jojal_protocol::wire::{join_signing_bytes, ClientMessage, ErrorCode, ServerMessage};
use jojal_protocol::{
    Envelope, Identity, SignalBody, SignedSignal, MAX_ROOM_PEERS, PROTOCOL_VERSION,
};
use jojal_signaling::{serve, ServerConfig};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn start() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, ServerConfig::default()));
    format!("ws://{addr}")
}

async fn recv(ws: &mut Ws) -> ServerMessage {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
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

/// 접속해서 challenge를 받는다.
async fn open(url: &str) -> (Ws, String) {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let ServerMessage::Challenge { protocol, nonce } = recv(&mut ws).await else {
        panic!("challenge가 먼저 와야 함")
    };
    assert_eq!(protocol, PROTOCOL_VERSION);
    (ws, nonce)
}

async fn join(url: &str, id: &Identity, room: &str) -> (Ws, ServerMessage) {
    let (mut ws, nonce) = open(url).await;
    let peer = id.public_key();
    send(
        &mut ws,
        &ClientMessage::Join {
            protocol: PROTOCOL_VERSION,
            room: room.into(),
            peer,
            signature: id.sign(&join_signing_bytes(&nonce, room, &peer)),
        },
    )
    .await;
    let reply = recv(&mut ws).await;
    (ws, reply)
}

#[tokio::test]
async fn relay_between_two_peers() {
    let url = start().await;
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();

    let (mut wa, welcome) = join(&url, &a, "방").await;
    assert_eq!(
        welcome,
        ServerMessage::Welcome {
            room: "방".into(),
            peers: vec![]
        }
    );
    let (mut wb, welcome) = join(&url, &b, "방").await;
    assert_eq!(
        welcome,
        ServerMessage::Welcome {
            room: "방".into(),
            peers: vec![a.public_key()]
        }
    );
    assert_eq!(
        recv(&mut wa).await,
        ServerMessage::PeerJoined {
            peer: b.public_key()
        }
    );

    // A → B 봉투가 그대로 전달된다.
    let envelope = Envelope::seal(
        &a,
        &SignedSignal {
            from: a.public_key(),
            to: b.public_key(),
            room: "방".into(),
            session: "s".into(),
            seq: 1,
            sent_at_ms: 0,
            body: SignalBody::Bye,
        },
    );
    send(
        &mut wa,
        &ClientMessage::Relay {
            to: b.public_key(),
            envelope: envelope.clone(),
        },
    )
    .await;
    assert_eq!(
        recv(&mut wb).await,
        ServerMessage::Relay {
            from: a.public_key(),
            envelope
        }
    );

    // B가 나가면 A가 안다.
    wb.close(None).await.unwrap();
    assert_eq!(
        recv(&mut wa).await,
        ServerMessage::PeerLeft {
            peer: b.public_key()
        }
    );
}

#[tokio::test]
async fn bad_join_signature_is_rejected() {
    let url = start().await;
    let a = Identity::generate().unwrap();
    let mallory = Identity::generate().unwrap();
    let (mut ws, nonce) = open(&url).await;
    // mallory가 a의 공개키로 들어가려 함
    let peer = a.public_key();
    send(
        &mut ws,
        &ClientMessage::Join {
            protocol: PROTOCOL_VERSION,
            room: "방".into(),
            peer,
            signature: mallory.sign(&join_signing_bytes(&nonce, "방", &peer)),
        },
    )
    .await;
    assert!(matches!(
        recv(&mut ws).await,
        ServerMessage::Error {
            code: ErrorCode::BadSignature,
            ..
        }
    ));
}

#[tokio::test]
async fn duplicate_key_and_full_room_are_rejected() {
    let url = start().await;
    let ids: Vec<Identity> = (0..=MAX_ROOM_PEERS)
        .map(|_| Identity::generate().unwrap())
        .collect();
    let mut sockets = Vec::new();
    for id in &ids[..MAX_ROOM_PEERS] {
        let (ws, reply) = join(&url, id, "full").await;
        assert!(matches!(reply, ServerMessage::Welcome { .. }), "{reply:?}");
        sockets.push(ws);
    }
    let (_, reply) = join(&url, &ids[0], "full").await;
    assert!(
        matches!(
            reply,
            ServerMessage::Error {
                code: ErrorCode::AlreadyJoined,
                ..
            }
        ),
        "{reply:?}"
    );
    let (_, reply) = join(&url, &ids[MAX_ROOM_PEERS], "full").await;
    assert!(
        matches!(
            reply,
            ServerMessage::Error {
                code: ErrorCode::RoomFull,
                ..
            }
        ),
        "{reply:?}"
    );
}

#[tokio::test]
async fn relay_to_someone_not_in_room_fails() {
    let url = start().await;
    let a = Identity::generate().unwrap();
    let elsewhere = Identity::generate().unwrap();
    let (mut wa, _) = join(&url, &a, "방1").await;
    let (_we, _) = join(&url, &elsewhere, "방2").await;
    let envelope = Envelope::seal(
        &a,
        &SignedSignal {
            from: a.public_key(),
            to: elsewhere.public_key(),
            room: "방1".into(),
            session: "s".into(),
            seq: 1,
            sent_at_ms: 0,
            body: SignalBody::Bye,
        },
    );
    send(
        &mut wa,
        &ClientMessage::Relay {
            to: elsewhere.public_key(),
            envelope,
        },
    )
    .await;
    assert!(matches!(
        recv(&mut wa).await,
        ServerMessage::Error {
            code: ErrorCode::UnknownPeer,
            ..
        }
    ));
}

#[tokio::test]
async fn oversized_message_closes_connection() {
    let url = start().await;
    let (mut ws, _) = open(&url).await;
    let big = "x".repeat(jojal_protocol::MAX_MESSAGE_BYTES + 1);
    let _ = ws.send(Message::text(big)).await;
    let next = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("서버가 반응해야 함");
    assert!(
        !matches!(next, Some(Ok(Message::Text(_)))),
        "큰 메시지에 정상 응답하면 안 됨: {next:?}"
    );
}
