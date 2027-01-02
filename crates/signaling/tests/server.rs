//! 시그널링 서버를 실제 웹소켓으로 두드려 보는 테스트.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jojal_protocol::wire::{
    join_signing_bytes, online_signing_bytes, ClientMessage, ErrorCode, ServerMessage,
};
use jojal_protocol::{
    Envelope, Identity, LobbyBody, LobbySignal, PublicKey, SignalBody, SignedSignal, Tag,
    MAX_ROOM_PEERS, PROTOCOL_VERSION,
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
    enter(url, id, id.public_key(), room, false).await
}

/// `id`로 서명해서 `peer`라고 말하며 들어간다.
async fn enter(
    url: &str,
    id: &Identity,
    peer: PublicKey,
    room: &str,
    resume: bool,
) -> (Ws, ServerMessage) {
    let (mut ws, nonce) = open(url).await;
    send(
        &mut ws,
        &ClientMessage::Join {
            protocol: PROTOCOL_VERSION,
            room: room.into(),
            peer,
            signature: id.sign(&join_signing_bytes(&nonce, room, &peer)),
            resume,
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
            peers: vec![],
            ice: vec![],
        }
    );
    let (mut wb, welcome) = join(&url, &b, "방").await;
    assert_eq!(
        welcome,
        ServerMessage::Welcome {
            room: "방".into(),
            peers: vec![a.public_key()],
            ice: vec![],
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
            peer: b.public_key(),
            lost: false,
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
            resume: false,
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
async fn ninth_person_is_rejected() {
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
    // 이미 안에 있던 사람이 다시 들어오는 것은 자리가 차도 된다 (#236)
    let (_ws, reply) = enter(&url, &ids[3], ids[3].public_key(), "full", true).await;
    assert!(matches!(reply, ServerMessage::Welcome { .. }), "{reply:?}");
}

fn people(welcome: &ServerMessage) -> &[PublicKey] {
    match welcome {
        ServerMessage::Welcome { peers, .. } => peers,
        other => panic!("들어가지 못함: {other:?}"),
    }
}

fn joined(id: &Identity) -> ServerMessage {
    ServerMessage::PeerJoined {
        peer: id.public_key(),
    }
}

fn left(id: &Identity, lost: bool) -> ServerMessage {
    ServerMessage::PeerLeft {
        peer: id.public_key(),
        lost,
    }
}

/// 옛 접속이 밀려났다는 말을 듣고 닫히는지 본다.
async fn is_replaced(ws: &mut Ws) {
    let why = recv(ws).await;
    let code = ErrorCode::AlreadyJoined;
    assert!(
        matches!(&why, ServerMessage::Error { code: c, .. } if *c == code),
        "{why:?}"
    );
    // 인사 없이 닫으면, 앱이 방금 보낸 것이 남아 있을 때 Windows에서는 까닭까지 함께 사라진다.
    let end = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
    assert!(matches!(end, Ok(Some(Ok(Message::Close(_))))), "{end:?}");
}

/// 통화하던 앱이 접속을 이어 가면 옛 접속을 대신하고, 나머지에게는 나갔다고 하지 않는다 (#236).
#[tokio::test]
async fn a_call_that_comes_back_takes_its_old_place() {
    let url = start().await;
    let [a, b, c] = [(); 3].map(|_| Identity::generate().unwrap());
    let (mut old, _) = join(&url, &a, "방").await;
    let (mut wb, _) = join(&url, &b, "방").await;
    recv(&mut old).await;

    let (_new, welcome) = enter(&url, &a, a.public_key(), "방", true).await;
    assert_eq!(people(&welcome), [b.public_key()]);
    is_replaced(&mut old).await;
    assert_eq!(recv(&mut wb).await, joined(&a), "나갔다는 말 없이");
    // 들어온 차례도 그대로라 방장이 바뀌지 않는다
    let (_wc, welcome) = join(&url, &c, "방").await;
    assert_eq!(people(&welcome), [a.public_key(), b.public_key()]);
    assert_eq!(
        recv(&mut wb).await,
        joined(&c),
        "옛 접속이 닫힌 것은 알리지 않는다"
    );
}

/// 앱을 껐다 켜서 처음부터 들어온 사람은 이어진 통화가 없으므로 나갔다 온 것으로 알린다.
#[tokio::test]
async fn a_fresh_start_with_the_same_key_leaves_and_joins() {
    let url = start().await;
    let [a, b, c] = [(); 3].map(|_| Identity::generate().unwrap());
    let (mut old, _) = join(&url, &a, "방").await;
    let (mut wb, _) = join(&url, &b, "방").await;
    recv(&mut old).await;

    let (_new, welcome) = join(&url, &a, "방").await;
    assert_eq!(people(&welcome), [b.public_key()]);
    is_replaced(&mut old).await;
    assert_eq!(recv(&mut wb).await, left(&a, false));
    assert_eq!(recv(&mut wb).await, joined(&a));
    let (_wc, welcome) = join(&url, &c, "방").await;
    assert_eq!(people(&welcome), [b.public_key(), a.public_key()]);
}

/// 다른 사람의 키로는 방에 있는 사람을 밀어낼 수 없다.
#[tokio::test]
async fn nobody_else_can_take_the_place() {
    let url = start().await;
    let [a, b, mallory] = [(); 3].map(|_| Identity::generate().unwrap());
    let (mut wa, _) = join(&url, &a, "방").await;
    for resume in [false, true] {
        let (_, reply) = enter(&url, &mallory, a.public_key(), "방", resume).await;
        let code = ErrorCode::BadSignature;
        assert!(matches!(reply, ServerMessage::Error { code: c, .. } if c == code));
    }
    // a는 아무 일도 겪지 않고 다음 소식을 듣는다
    let (_wb, welcome) = join(&url, &b, "방").await;
    assert_eq!(people(&welcome), [a.public_key()]);
    assert_eq!(recv(&mut wa).await, joined(&b));
}

/// 인사 없이 끊긴 것과 스스로 나간 것을 나눠 알린다.
#[tokio::test]
async fn a_dropped_connection_is_not_called_leaving() {
    let url = start().await;
    let [a, b, c] = [(); 3].map(|_| Identity::generate().unwrap());
    let (mut wa, _) = join(&url, &a, "방").await;
    let (wb, _) = join(&url, &b, "방").await;
    let (mut wc, _) = join(&url, &c, "방").await;
    recv(&mut wa).await;
    recv(&mut wa).await;
    drop(wb);
    assert_eq!(recv(&mut wa).await, left(&b, true));
    wc.close(None).await.unwrap();
    assert_eq!(recv(&mut wa).await, left(&c, false));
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

async fn start_with(config: ServerConfig) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, config));
    format!("ws://{addr}")
}

async fn submit(url: &str, revocation: jojal_protocol::Revocation) -> ServerMessage {
    let (mut ws, _) = open(url).await;
    send(&mut ws, &ClientMessage::Revoke { revocation }).await;
    recv(&mut ws).await
}

#[tokio::test]
async fn revoked_key_is_kicked_and_kept_out() {
    let dir = std::env::temp_dir().join(format!("jojal-revoke-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("revoked.txt");
    let _ = std::fs::remove_file(&file);
    let config = ServerConfig {
        revoked_file: Some(file.clone()),
        ..ServerConfig::default()
    };
    let url = start_with(config.clone()).await;
    let lost = Identity::generate().unwrap();
    let friend = Identity::generate().unwrap();
    let (mut w_lost, _) = join(&url, &lost, "방").await;
    let (mut w_friend, _) = join(&url, &friend, "방").await;
    assert!(matches!(
        recv(&mut w_lost).await,
        ServerMessage::PeerJoined { .. }
    ));

    // 남이 만든 가짜 증명서는 거절
    let attacker = Identity::generate().unwrap();
    let mut forged = jojal_protocol::Revocation::create(&attacker, 1);
    forged.key = lost.public_key();
    assert!(matches!(
        submit(&url, forged).await,
        ServerMessage::Error {
            code: ErrorCode::BadSignature,
            ..
        }
    ));

    // 진짜 증명서: 받아들이고, 방에 있던 그 키를 내보내고, 친구에게 나갔다고 알린다
    let real = jojal_protocol::Revocation::create(&lost, 2);
    assert_eq!(
        submit(&url, real).await,
        ServerMessage::Revoked {
            key: lost.public_key()
        }
    );
    assert!(matches!(
        recv(&mut w_lost).await,
        ServerMessage::Error {
            code: ErrorCode::Revoked,
            ..
        }
    ));
    assert_eq!(
        recv(&mut w_friend).await,
        ServerMessage::PeerLeft {
            peer: lost.public_key(),
            lost: false,
        }
    );

    // 다시 들어오려 해도 막힌다
    let (_, reply) = join(&url, &lost, "다른방").await;
    assert!(matches!(
        reply,
        ServerMessage::Error {
            code: ErrorCode::Revoked,
            ..
        }
    ));

    // 서버를 다시 켜도 파일에서 읽어 계속 막는다
    let url2 = start_with(config).await;
    let (_, reply) = join(&url2, &lost, "방").await;
    assert!(matches!(
        reply,
        ServerMessage::Error {
            code: ErrorCode::Revoked,
            ..
        }
    ));
    let (_, ok) = join(&url2, &friend, "방").await;
    assert!(matches!(ok, ServerMessage::Welcome { .. }));
    let _ = std::fs::remove_dir_all(&dir);
}

async fn go_online(url: &str, id: &Identity, nickname: &str) -> (Ws, ServerMessage) {
    let (mut ws, nonce) = open(url).await;
    let peer = id.public_key();
    send(
        &mut ws,
        &ClientMessage::Online {
            protocol: PROTOCOL_VERSION,
            peer,
            nickname: nickname.into(),
            signature: id.sign(&online_signing_bytes(&nonce, nickname, &peer)),
        },
    )
    .await;
    let reply = recv(&mut ws).await;
    (ws, reply)
}

fn lobby_envelope(from: &Identity, to: &Identity) -> Envelope {
    LobbySignal {
        from: from.public_key(),
        to: to.public_key(),
        session: "s".into(),
        seq: 1,
        sent_at_ms: 0,
        body: LobbyBody::FriendRequest {
            nickname: "가".into(),
            color: None,
        },
    }
    .seal(from)
}

#[tokio::test]
async fn find_by_handle_and_relay_in_lobby() {
    let url = start().await;
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let (mut wa, hello) = go_online(&url, &a, "가").await;
    assert!(matches!(hello, ServerMessage::Online { .. }));
    let (mut wb, hello_b) = go_online(&url, &b, "Mac").await;
    assert_eq!(hello, hello_b, "같은 서버는 같은 값을 알려 준다");

    let tag = Tag::of(&b.public_key());
    let find = |nickname: &str| ClientMessage::Find {
        nickname: nickname.into(),
        tag,
    };
    // 대소문자는 가리지 않고, 닉네임이 다르면 못 찾는다.
    for (nickname, found) in [("mac", vec![b.public_key()]), ("Mac2", vec![])] {
        send(&mut wa, &find(nickname)).await;
        let ServerMessage::Found { keys, .. } = recv(&mut wa).await else {
            panic!("찾은 결과가 와야 함")
        };
        assert_eq!(keys, found, "{nickname}");
    }

    // 옛 앱이 보내는 짧은 태그로는 찾지 못한다. 접속은 그대로다.
    let old = format!(
        r#"{{"type":"find","nickname":"Mac","tag":"{}"}}"#,
        &tag.as_str()[..6]
    );
    wa.send(Message::text(old)).await.unwrap();
    assert!(matches!(
        recv(&mut wa).await,
        ServerMessage::Error { code, .. } if code == ErrorCode::BadRequest
    ));

    let envelope = lobby_envelope(&a, &b);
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
            envelope: envelope.clone()
        }
    );

    // 상대가 없어도 "없음"이라고 알려 주지 않는다: 다음에 오는 것은 뒤에 한 찾기의 답이다.
    drop(wb);
    tokio::time::sleep(Duration::from_millis(100)).await;
    send(
        &mut wa,
        &ClientMessage::Relay {
            to: b.public_key(),
            envelope,
        },
    )
    .await;
    send(&mut wa, &find("mac")).await;
    assert_eq!(
        recv(&mut wa).await,
        ServerMessage::Found {
            nickname: "mac".into(),
            tag,
            keys: vec![]
        }
    );
}

#[tokio::test]
async fn lobby_rejects_forged_signature_and_revoked_key() {
    let url = start().await;
    let a = Identity::generate().unwrap();
    let mallory = Identity::generate().unwrap();
    // a의 공개키로 들어가려는 다른 사람
    let (mut ws, nonce) = open(&url).await;
    let peer = a.public_key();
    send(
        &mut ws,
        &ClientMessage::Online {
            protocol: PROTOCOL_VERSION,
            peer,
            nickname: "가".into(),
            signature: mallory.sign(&online_signing_bytes(&nonce, "가", &peer)),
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

    // 로비에 있는 동안 키가 폐기되면 내보내지고 다시 들어오지 못한다.
    let (mut wa, _) = go_online(&url, &a, "가").await;
    let (mut other, _) = open(&url).await;
    send(
        &mut other,
        &ClientMessage::Revoke {
            revocation: jojal_protocol::Revocation::create(&a, 1),
        },
    )
    .await;
    assert!(matches!(
        recv(&mut other).await,
        ServerMessage::Revoked { .. }
    ));
    assert!(matches!(
        recv(&mut wa).await,
        ServerMessage::Error {
            code: ErrorCode::Revoked,
            ..
        }
    ));
    let (_, reply) = go_online(&url, &a, "가").await;
    assert!(matches!(
        reply,
        ServerMessage::Error {
            code: ErrorCode::Revoked,
            ..
        }
    ));
}

#[tokio::test]
async fn finding_is_rate_limited() {
    let url = start().await;
    let a = Identity::generate().unwrap();
    let (mut wa, _) = go_online(&url, &a, "가").await;
    let mut limited = false;
    for _ in 0..15 {
        send(
            &mut wa,
            &ClientMessage::Find {
                nickname: "나".into(),
                tag: "0000000000".parse().unwrap(),
            },
        )
        .await;
        limited |= matches!(
            recv(&mut wa).await,
            ServerMessage::Error {
                code: ErrorCode::RateLimited,
                ..
            }
        );
    }
    assert!(limited);
}

#[tokio::test]
async fn same_key_can_reconnect_to_lobby() {
    let url = start().await;
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let (mut wa, _) = go_online(&url, &a, "가").await;
    // 네트워크가 끊겼다 다시 붙은 것처럼 옛 접속이 남아 있어도 새 접속이 받는다.
    let (_old, _) = go_online(&url, &b, "나").await;
    let (mut new, hello) = go_online(&url, &b, "나").await;
    assert!(matches!(hello, ServerMessage::Online { .. }));
    send(
        &mut wa,
        &ClientMessage::Relay {
            to: b.public_key(),
            envelope: lobby_envelope(&a, &b),
        },
    )
    .await;
    assert!(matches!(recv(&mut new).await, ServerMessage::Relay { .. }));
}
