//! 서버 PC가 통화 중에 업데이트하지 않도록, 통화가 있는지를 파일로 알려 주는지 본다 (#256).

use std::path::Path;
use std::time::{Duration, SystemTime};

use futures_util::{SinkExt, StreamExt};
use jojal_protocol::wire::{join_signing_bytes, online_signing_bytes, ClientMessage};
use jojal_protocol::{Identity, Revocation, PROTOCOL_VERSION};
use jojal_signaling::{serve, ServerConfig};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn start(calls: &Path) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let config = ServerConfig {
        calls_file: Some(calls.to_owned()),
        ..ServerConfig::default()
    };
    tokio::spawn(serve(listener, config));
    url
}

async fn recv(ws: &mut Ws) -> Value {
    loop {
        let msg = timeout(Duration::from_secs(10), ws.next()).await;
        if let Message::Text(t) = msg.expect("시간 초과").expect("닫힘").unwrap() {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

/// 접속해서 첫 메시지를 보내고 `reply`가 오는지 본다.
async fn open(url: &str, reply: &str, hello: impl FnOnce(&str) -> Value) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let nonce = recv(&mut ws).await["nonce"].as_str().unwrap().to_owned();
    ws.send(Message::text(hello(&nonce).to_string()))
        .await
        .unwrap();
    let got = recv(&mut ws).await;
    assert_eq!(got["type"], reply, "{got}");
    ws
}

async fn join(url: &str, id: &Identity, room: &str) -> Ws {
    let peer = id.public_key();
    open(url, "welcome", |nonce| {
        let signature = id.sign(&join_signing_bytes(nonce, room, &peer));
        json!({"type": "join", "protocol": PROTOCOL_VERSION, "room": room, "peer": peer, "signature": signature})
    })
    .await
}

async fn lobby(url: &str, id: &Identity) -> Ws {
    let peer = id.public_key();
    open(url, "online", |nonce| {
        let signature = id.sign(&online_signing_bytes(nonce, "참새", &peer));
        json!({"type": "online", "protocol": PROTOCOL_VERSION, "nickname": "참새", "peer": peer, "signature": signature})
    })
    .await
}

fn read(calls: &Path) -> String {
    std::fs::read_to_string(calls).unwrap_or_default()
}

/// 파일이 `want`가 될 때까지 기다린다.
async fn becomes(calls: &Path, want: &str) {
    for _ in 0..200 {
        if read(calls) == want {
            return;
        }
        sleep(Duration::from_millis(10)).await;
    }
    panic!("{want}이어야 하는데 {:?}", read(calls));
}

fn id() -> Identity {
    Identity::generate().unwrap()
}

#[tokio::test]
async fn the_file_says_whether_anyone_is_in_a_call() {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls");
    let url = start(&calls).await;
    becomes(&calls, "idle").await;

    // 앱이 켜져 있기만 한 것은 통화가 아니다
    let _online = lobby(&url, &id()).await;
    assert_eq!(read(&calls), "idle");

    // 들어갔다는 답을 받았을 때는 이미 적혀 있다. 혼자 기다리는 사람도 통화로 친다.
    let (a, b, c) = (id(), id(), id());
    let mut wa = join(&url, &a, "비밀방").await;
    assert_eq!(read(&calls), "busy");
    let mut wb = join(&url, &b, "비밀방").await;
    let wc = join(&url, &c, "다른방").await;
    // 누가, 몇 명이, 어느 방에 있는지는 적지 않는다
    assert_eq!(read(&calls), "busy");

    // 한 명이라도 남아 있으면 그대로다. 스스로 나가도, 말없이 끊겨도 센다.
    wa.close(None).await.unwrap();
    drop(wc);
    assert_eq!(recv(&mut wb).await["type"], "peer_left");
    sleep(Duration::from_millis(100)).await;
    assert_eq!(read(&calls), "busy");
    drop(wb);
    becomes(&calls, "idle").await;
}

/// 스크립트는 파일이 바뀐 시각으로 통화가 언제 끝났는지 안다.
#[tokio::test]
async fn the_file_remembers_when_the_last_call_ended() {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls");
    let url = start(&calls).await;
    becomes(&calls, "idle").await;
    let old = SystemTime::now() - Duration::from_secs(600);
    let age = |t: SystemTime| {
        let f = std::fs::File::options().write(true).open(&calls).unwrap();
        f.set_modified(t).unwrap();
    };
    let changed = || std::fs::metadata(&calls).unwrap().modified().unwrap() > old;

    age(old);
    drop(lobby(&url, &id()).await);
    sleep(Duration::from_millis(100)).await;
    assert!(!changed(), "로비에 드나든 것은 통화가 끝난 것이 아니다");

    let call = join(&url, &id(), "방").await;
    age(old);
    drop(call);
    becomes(&calls, "idle").await;
    assert!(changed(), "통화가 끝난 시각이 남아야 한다");
}

#[tokio::test]
async fn a_revoked_key_does_not_leave_a_call_behind() {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls");
    let url = start(&calls).await;
    let lost = id();
    let _ws = join(&url, &lost, "방").await;
    assert_eq!(read(&calls), "busy");
    let revoke = ClientMessage::Revoke {
        revocation: Revocation::create(&lost, 1),
    };
    open(&url, "revoked", |_| serde_json::to_value(&revoke).unwrap()).await;
    becomes(&calls, "idle").await;
}

/// 파일을 적을 수 없어도 통화는 되어야 한다.
#[tokio::test]
async fn calls_work_even_if_the_file_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("없는폴더/calls");
    let url = start(&calls).await;
    join(&url, &id(), "방").await;
    assert!(!calls.exists());
}
