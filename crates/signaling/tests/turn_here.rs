//! 서버 PC의 TURN 주소: 집의 공인 주소를 STUN으로 알아내 앱에 알려 준다.

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jojal_protocol::wire::{join_signing_bytes, ClientMessage, IceServer, ServerMessage};
use jojal_protocol::{Identity, PROTOCOL_VERSION};
use jojal_signaling::{ask, serve, IceConfig, ServerConfig};
use tokio::net::UdpSocket;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

const A: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 7);
const B: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 9);

/// 물어보면 정해 둔 주소를 답하는 STUN 서버. `None`이면 답하지 않는다.
async fn stun(says: Arc<Mutex<Option<Ipv4Addr>>>) -> String {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let url = format!("stun:{}", socket.local_addr().unwrap());
    tokio::spawn(async move {
        let mut buf = [0u8; 1500];
        loop {
            let (n, from) = socket.recv_from(&mut buf).await.unwrap();
            assert_eq!((n, &buf[..2]), (20, &[0u8, 1][..]), "STUN 바인딩 요청");
            let Some(ip) = *says.lock().unwrap() else {
                continue;
            };
            let mut reply = vec![1, 1, 0, 12];
            reply.extend_from_slice(&buf[4..20]);
            reply.extend_from_slice(&[0, 0x20, 0, 8, 0, 1, 0, 0]);
            let cookie = [0x21, 0x12, 0xa4, 0x42];
            reply.extend(ip.octets().iter().zip(cookie).map(|(a, b)| a ^ b));
            socket.send_to(&reply, from).await.unwrap();
        }
    });
    url
}

async fn start(stun: Vec<String>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let config = ServerConfig {
        cloudflare_tunnel: true,
        address_check: Duration::from_millis(100),
        ice: IceConfig {
            stun,
            turn_port: Some(3478),
            turn_secret: "secret".into(),
            ..IceConfig::default()
        },
        ..ServerConfig::default()
    };
    tokio::spawn(serve(listener, config));
    addr.to_string()
}

/// `from`에서 새 키로 방에 들어가, 서버가 알려 준 TURN을 본다.
async fn turn_for(addr: &str, from: &str) -> Option<IceServer> {
    let mut request = format!("ws://{addr}").into_client_request().unwrap();
    let headers = request.headers_mut();
    headers.insert("CF-Connecting-IP", from.parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let id = Identity::generate().unwrap();
    loop {
        let Message::Text(text) = ws.next().await.unwrap().unwrap() else {
            continue;
        };
        match serde_json::from_str(text.as_str()).unwrap() {
            ServerMessage::Challenge { nonce, .. } => {
                let peer = id.public_key();
                let join = ClientMessage::Join {
                    protocol: PROTOCOL_VERSION,
                    room: "방".into(),
                    peer,
                    signature: id.sign(&join_signing_bytes(&nonce, "방", &peer)),
                };
                let join = serde_json::to_string(&join).unwrap();
                ws.send(Message::text(join)).await.unwrap();
            }
            ServerMessage::Welcome { ice, .. } => {
                return ice.into_iter().find(|s| s.urls[0].starts_with("turn:"));
            }
            other => panic!("{other:?}"),
        }
    }
}

/// 서버가 이 주소의 TURN을 알려 줄 때까지 기다린다.
async fn announces(addr: &str, ip: Ipv4Addr) -> bool {
    let want = [format!("turn:{ip}:3478")];
    let seen = async {
        while turn_for(addr, "192.0.2.1").await.map(|t| t.urls) != Some(want.to_vec()) {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(10), seen).await.is_ok()
}

#[tokio::test]
async fn the_home_address_is_found_and_followed() {
    let says = Arc::new(Mutex::new(Some(A)));
    // 첫 STUN 서버가 답하지 않으면 다음 것에 묻는다.
    let dead = stun(Arc::default()).await;
    let addr = start(vec![dead, stun(says.clone()).await]).await;
    assert!(announces(&addr, A).await, "주소를 알아내지 못함");
    *says.lock().unwrap() = Some(B);
    assert!(announces(&addr, B).await, "바뀐 주소를 따라가지 못함");
}

#[tokio::test]
async fn a_known_address_is_kept_while_the_stun_server_is_silent() {
    let says = Arc::new(Mutex::new(Some(A)));
    let addr = start(vec![stun(says.clone()).await]).await;
    assert!(announces(&addr, A).await);
    *says.lock().unwrap() = None;
    // 한 번 묻고 포기하는 데 3초쯤 걸린다.
    sleep(Duration::from_millis(3500)).await;
    let turn = turn_for(&addr, "192.0.2.1").await.expect("주소를 잊음");
    assert_eq!(turn.urls, [format!("turn:{A}:3478")]);
}

#[tokio::test]
async fn an_unknown_address_is_not_announced() {
    let addr = start(vec![stun(Arc::default()).await]).await;
    sleep(Duration::from_millis(300)).await;
    assert!(turn_for(&addr, "127.0.0.1").await.is_none());
}

/// 집 안에서 집의 공인 주소로 접속하는 것을 막는 공유기가 많다.
#[tokio::test]
async fn people_at_home_also_get_the_home_address() {
    let addr = start(vec![stun(Arc::new(Mutex::new(Some(A)))).await]).await;
    assert!(announces(&addr, A).await);
    let public = format!("turn:{A}:3478");
    // STUN 서버가 이 컴퓨터에 있으므로 집 안 주소는 127.0.0.1이다.
    let both = ["turn:127.0.0.1:3478".to_owned(), public.clone()];
    for home in [A.to_string().as_str(), "192.168.0.5"] {
        assert_eq!(turn_for(&addr, home).await.unwrap().urls, both, "{home}");
    }
    let away = turn_for(&addr, "192.0.2.1").await.unwrap().urls;
    assert_eq!(
        away,
        [public],
        "집 안 주소는 집에서 온 사람에게만 알려 준다"
    );
}

#[tokio::test]
async fn turn_users_are_counted_by_internet_address() {
    let addr = start(vec![stun(Arc::new(Mutex::new(Some(A)))).await]).await;
    assert!(announces(&addr, A).await);
    let mut names = vec![];
    for from in ["203.0.113.1", "203.0.113.1", "203.0.113.2"] {
        let turn = turn_for(&addr, from).await.unwrap();
        names.push(turn.username.split_once(':').unwrap().1.to_owned());
    }
    assert_eq!(names[0], names[1], "키를 새로 만들어도 같은 사람으로 센다");
    assert_ne!(names[0], names[2]);
}

#[tokio::test]
async fn asking_waits_for_a_lost_answer_but_not_forever() {
    let says = Arc::new(Mutex::new(None));
    let url = stun(says.clone()).await;
    let late = tokio::spawn({
        let url = url.clone();
        async move { ask(&url).await }
    });
    sleep(Duration::from_millis(200)).await;
    *says.lock().unwrap() = Some(A);
    assert_eq!(late.await.unwrap(), Some(A), "한 번 놓쳐도 다시 묻는다");
    *says.lock().unwrap() = None;
    let gave_up = timeout(Duration::from_secs(5), ask(&url)).await;
    assert_eq!(gave_up.expect("끝없이 기다림"), None);
}
