//! 앱이 STUN/TURN 주소를 시그널링 서버에게서 받아 쓰는지 본다 (#33).

use std::sync::Arc;
use std::time::Duration;

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle, IceServerConfig};
use jojal_core::profile::Friends;
use jojal_core::signaling::SignalingClient;
use jojal_core::Identity;
use jojal_signaling::{serve, IceConfig, ServerConfig};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

async fn start_server(ice: IceConfig) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let config = ServerConfig {
        ice,
        ..ServerConfig::default()
    };
    tokio::spawn(serve(listener, config));
    format!("ws://{addr}")
}

type Side = (CallHandle, UnboundedReceiver<CallEvent>);

/// 서로 친구인 두 사람이 통화를 시작한다.
async fn two_friends(url: &str, ice: Vec<IceServerConfig>, hide_ip: bool) -> (Side, Side) {
    let ids = [0, 1].map(|_| Arc::new(Identity::generate().unwrap()));
    let mut sides = vec![];
    for (me, friend) in [(0, 1), (1, 0)] {
        let mut friends = Friends::default();
        friends.add("상대", ids[friend].public_key()).unwrap();
        let config = CallConfig {
            server_url: url.to_owned(),
            room: "방".into(),
            ice_servers: ice.clone(),
            audio: AudioMode::Synthetic,
            share: Default::default(),
            hide_ip,
        };
        sides.push(start_call(ids[me].clone(), friends, config).await.unwrap());
    }
    let b = sides.pop().unwrap();
    (sides.pop().unwrap(), b)
}

/// STUN 질문이 오는지 듣는 소켓. 이 컴퓨터의 네트워크 주소로 받는다.
async fn stun_listener() -> (UdpSocket, String) {
    let socket = UdpSocket::bind("0.0.0.0:0").await.unwrap();
    let ip = if_addrs::get_if_addrs()
        .unwrap()
        .into_iter()
        .find(|i| !i.is_loopback() && i.ip().is_ipv4())
        .map_or("127.0.0.1".into(), |i| i.ip().to_string());
    let port = socket.local_addr().unwrap().port();
    (socket, format!("stun:{ip}:{port}"))
}

/// 정해진 시간 안에 STUN 바인딩 요청(RFC 8489의 매직 쿠키)이 왔는지.
async fn asked(socket: &UdpSocket, secs: u64) -> bool {
    let mut buf = [0u8; 1500];
    timeout(Duration::from_secs(secs), async {
        loop {
            let Ok((n, _)) = socket.recv_from(&mut buf).await else {
                continue;
            };
            if n >= 20 && buf[..2] == [0, 1] && buf[4..8] == [0x21, 0x12, 0xa4, 0x42] {
                return;
            }
        }
    })
    .await
    .is_ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn apps_use_the_stun_server_the_signaling_server_names() {
    let (socket, stun) = stun_listener().await;
    let url = start_server(IceConfig {
        stun: vec![stun],
        ..IceConfig::default()
    })
    .await;
    let _call = two_friends(&url, vec![], false).await;
    assert!(asked(&socket, 15).await, "STUN 서버에 묻지 않음");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn addresses_given_by_hand_win() {
    let (from_server, stun) = stun_listener().await;
    let (by_hand, mine) = stun_listener().await;
    let url = start_server(IceConfig {
        stun: vec![stun],
        ..IceConfig::default()
    })
    .await;
    let mine = IceServerConfig {
        urls: vec![mine],
        ..Default::default()
    };
    let _call = two_friends(&url, vec![mine], false).await;
    assert!(asked(&by_hand, 15).await, "준 주소를 쓰지 않음");
    assert!(!asked(&from_server, 1).await, "서버가 준 주소도 씀");
}

/// 서버가 만들어 준 임시 비밀번호를 진짜 coturn이 받아들이는지. `use-auth-secret`으로 띄운 coturn의
/// 주소와 비밀 값이 `JOJAL_TURN_REST_URL`, `JOJAL_TURN_REST_SECRET`에 있을 때만 돈다 (CI의 Linux).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_password_from_the_server_works_with_coturn() {
    let Ok(turn) = std::env::var("JOJAL_TURN_REST_URL") else {
        println!("JOJAL_TURN_REST_URL이 없어 건너뜀");
        return;
    };
    let url = start_server(IceConfig {
        turn: vec![turn],
        turn_secret: std::env::var("JOJAL_TURN_REST_SECRET").unwrap(),
        ..IceConfig::default()
    })
    .await;
    // 서버가 준 것을 그대로 써서, TURN으로만 연결되게 한다.
    let probe = Arc::new(Identity::generate().unwrap());
    let ice = SignalingClient::connect(&url, "다른방", probe)
        .await
        .unwrap()
        .ice;
    let ((ha, mut ea), (_hb, mut eb)) = two_friends(&url, ice, true).await;
    for events in [&mut ea, &mut eb] {
        let ok = timeout(Duration::from_secs(20), async {
            while let Some(ev) = events.recv().await {
                if matches!(ev, CallEvent::Connected { .. }) {
                    return true;
                }
            }
            false
        });
        assert!(matches!(ok.await, Ok(true)), "TURN으로 연결되지 않음");
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let stats = ha.stats().await.unwrap();
    assert_eq!(stats[0].stats.route.as_deref(), Some("relay"));
}
