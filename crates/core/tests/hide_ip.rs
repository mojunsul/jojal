//! IP 숨기기: 두 친구가 TURN 서버를 거쳐서만 연결되는지 본다.
//!
//! TURN 서버가 있어야 해서 `JOJAL_TURN_URL`(예: `turn:127.0.0.1:3478`)이 있을 때만 돈다.
//! CI의 Linux 러너는 coturn을 띄워서 돌린다. 사용자 이름과 비밀번호는 `JOJAL_TURN_USER`, `JOJAL_TURN_PASS`.

use std::sync::Arc;
use std::time::Duration;

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, IceServerConfig};
use jojal_core::profile::Friends;
use jojal_core::Identity;
use tokio::time::timeout;

async fn start_server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(jojal_signaling::serve(
        listener,
        jojal_signaling::ServerConfig::default(),
    ));
    format!("ws://{addr}")
}

fn config(url: &str, ice: Vec<IceServerConfig>, hide_ip: bool) -> CallConfig {
    CallConfig {
        server_url: url.to_owned(),
        room: "hide-ip".to_owned(),
        ice_servers: ice,
        audio: AudioMode::Synthetic,
        share: Default::default(),
        hide_ip,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hide_ip_needs_a_turn_server() {
    let url = start_server().await;
    let id = Arc::new(Identity::generate().unwrap());
    let stun = IceServerConfig {
        urls: vec!["stun:127.0.0.1:3478".into()],
        ..Default::default()
    };
    let err = start_call(id, Friends::default(), config(&url, vec![stun], true))
        .await
        .err()
        .expect("TURN 없이 IP 숨기기는 시작하지 않아야 함");
    assert!(err.to_string().contains("TURN"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hidden_ip_call_goes_through_turn() {
    let Ok(turn) = std::env::var("JOJAL_TURN_URL") else {
        println!("JOJAL_TURN_URL이 없어 건너뜀");
        return;
    };
    let ice = vec![IceServerConfig {
        urls: vec![turn],
        username: std::env::var("JOJAL_TURN_USER").unwrap_or_default(),
        password: std::env::var("JOJAL_TURN_PASS").unwrap_or_default(),
    }];
    let url = start_server().await;
    let a_id = Arc::new(Identity::generate().unwrap());
    let b_id = Arc::new(Identity::generate().unwrap());
    let mut fa = Friends::default();
    fa.add("비", b_id.public_key()).unwrap();
    let mut fb = Friends::default();
    fb.add("에이", a_id.public_key()).unwrap();
    // A만 숨겨도 A 쪽 후보가 중계뿐이라 길은 TURN을 지난다. B는 보통 설정.
    let (ha, mut ea) = start_call(a_id, fa, config(&url, ice.clone(), true))
        .await
        .unwrap();
    let (hb, mut eb) = start_call(b_id, fb, config(&url, ice, false))
        .await
        .unwrap();
    for (name, events) in [("A", &mut ea), ("B", &mut eb)] {
        let ok = timeout(Duration::from_secs(20), async {
            while let Some(ev) = events.recv().await {
                if matches!(ev, CallEvent::Connected { .. }) {
                    return true;
                }
            }
            false
        })
        .await;
        assert!(matches!(ok, Ok(true)), "{name} 연결 실패");
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let a = ha.stats().await.unwrap();
    println!("A 길: {:?}, RTT {:?}", a[0].stats.route, a[0].stats.rtt_ms);
    assert_eq!(
        a[0].stats.route.as_deref(),
        Some("relay"),
        "A는 TURN 중계로만 나가야 함"
    );
    ha.hang_up().await;
    hb.hang_up().await;
}

/// TURN(서버 PC)을 거치는 화면 공유는 720p까지만 보낸다 (#61). 1080p 화면을 공유해도 받는 쪽은
/// 세로 720 이하로 받는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_screen_over_turn_is_capped_at_720p() {
    let Ok(turn) = std::env::var("JOJAL_TURN_URL") else {
        println!("JOJAL_TURN_URL이 없어 건너뜀");
        return;
    };
    let ice = vec![IceServerConfig {
        urls: vec![turn],
        username: std::env::var("JOJAL_TURN_USER").unwrap_or_default(),
        password: std::env::var("JOJAL_TURN_PASS").unwrap_or_default(),
    }];
    let url = start_server().await;
    let a_id = Arc::new(Identity::generate().unwrap());
    let b_id = Arc::new(Identity::generate().unwrap());
    let mut fa = Friends::default();
    fa.add("비", b_id.public_key()).unwrap();
    let mut fb = Friends::default();
    fb.add("에이", a_id.public_key()).unwrap();
    let mut share = jojal_core::quality::ShareSettings {
        codec: jojal_core::quality::ShareCodec::Vp8,
        ..Default::default()
    };
    share.max_bitrate_bps = 3_000_000;
    let mut ca = config(&url, ice.clone(), true);
    ca.share = share.clone();
    let mut cb = config(&url, ice, false);
    cb.share = share;
    let (ha, mut ea) = start_call(a_id, fa, ca).await.unwrap();
    let (hb, mut eb) = start_call(b_id, fb, cb).await.unwrap();
    let mut video = None;
    let ok = timeout(Duration::from_secs(20), async {
        let mut connected = false;
        while let Some(ev) = eb.recv().await {
            match ev {
                CallEvent::Connected { .. } => connected = true,
                CallEvent::RemoteVideo { video: v, .. } => video = Some(v),
                _ => {}
            }
            if connected && video.is_some() {
                return true;
            }
        }
        false
    })
    .await;
    assert!(matches!(ok, Ok(true)), "B 연결 실패");
    let mut video = video.unwrap();
    // A도 연결될 때까지 (A의 이벤트를 비운다)
    let _ = timeout(Duration::from_secs(10), async {
        while let Some(ev) = ea.recv().await {
            if matches!(ev, CallEvent::Connected { .. }) {
                break;
            }
        }
    })
    .await;
    ha.start_share(jojal_core::capture::CaptureConfig {
        target: jojal_core::capture::CaptureTarget::TestPattern {
            width: 1920,
            height: 1080,
        },
        fps: 15,
        max_size: (1920, 1080),
        include_cursor: false,
        audio: false,
    })
    .unwrap();
    // 처음 2초 안에 TURN을 알아채고 줄인다. 그 뒤로 받은 프레임을 본다.
    let start = tokio::time::Instant::now();
    let mut late = Vec::new();
    while start.elapsed() < Duration::from_secs(9) {
        let Ok(Some(frame)) = timeout(Duration::from_secs(3), video.next_frame()).await else {
            break;
        };
        if start.elapsed() > Duration::from_secs(6) {
            late.push((frame.buffer.width(), frame.buffer.height()));
        }
    }
    let sent = ha.stats().await.unwrap();
    println!(
        "A가 보냄: {:?}, B가 받은 크기(뒤 3초): {:?}",
        sent[0].stats.send_line(),
        late.iter().collect::<std::collections::BTreeSet<_>>()
    );
    assert!(
        late.len() >= 10,
        "TURN으로 받은 화면이 적음: {}",
        late.len()
    );
    assert!(
        late.iter().all(|(_, h)| *h <= 720),
        "TURN 화면 공유가 720p를 넘음: {late:?}"
    );
    ha.hang_up().await;
    hb.hang_up().await;
}
