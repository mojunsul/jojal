//! 화면 공유 포워딩 계획(M5): 참가자끼리 업로드를 알려 주고, 공유하는 사람의 업로드가 모자라면
//! 업로드가 가장 넉넉한 참가자를 포워더로 정해 모두에게 알리는지, 포워더가 나가면 다음 사람으로
//! 바로 넘기는지 본다. (아직 영상을 실제로 넘겨 보내지는 않는다.)
//!
//! 이 컴퓨터 안의 연결은 업로드가 사실상 끝이 없으므로 참가자마다 업로드를 직접 정한다.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle};
use jojal_core::capture::{CaptureConfig, CaptureTarget};
use jojal_core::profile::Friends;
use jojal_core::relay::UplinkBasis;
use jojal_core::Identity;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

const MBPS: u64 = 1_000_000;

async fn start_server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(jojal_signaling::serve(
        listener,
        jojal_signaling::ServerConfig::default(),
    ));
    format!("ws://{addr}")
}

struct Member {
    name: &'static str,
    handle: CallHandle,
    events: UnboundedReceiver<CallEvent>,
    connected: HashSet<String>,
    log: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct Plan {
    sharer: String,
    forwarder: Option<String>,
    via: HashSet<String>,
    me_forwarding: bool,
}

impl Member {
    /// `pred`가 참을 돌려주는 이벤트가 올 때까지 기다린다.
    async fn wait_for<T>(
        &mut self,
        what: &str,
        secs: u64,
        mut pred: impl FnMut(&CallEvent) -> Option<T>,
    ) -> T {
        let res = timeout(Duration::from_secs(secs), async {
            while let Some(ev) = self.events.recv().await {
                self.log.push(format!("{ev:?}"));
                if let CallEvent::Connected { name, .. } = &ev {
                    self.connected.insert(name.clone());
                }
                if let Some(t) = pred(&ev) {
                    return Some(t);
                }
            }
            None
        })
        .await;
        match res {
            Ok(Some(t)) => t,
            _ => panic!(
                "{} {what} 대기 실패. 지금까지 이벤트: {:#?}",
                self.name, self.log
            ),
        }
    }

    async fn wait_connected(&mut self, n: usize) {
        while self.connected.len() < n {
            self.wait_for("연결", 30, |e| {
                matches!(e, CallEvent::Connected { .. }).then_some(())
            })
            .await;
        }
    }

    /// 포워더가 `forwarder`인 계획이 올 때까지 기다린다 (그 전 계획은 건너뛴다).
    async fn wait_plan(&mut self, forwarder: Option<&str>) -> Plan {
        let want = forwarder.map(str::to_owned);
        self.wait_for(&format!("포워더 {want:?} 계획"), 30, |e| match e {
            CallEvent::RelayPlan {
                sharer,
                forwarder,
                via,
                me_forwarding,
                ..
            } if *forwarder == want => Some(Plan {
                sharer: sharer.clone(),
                forwarder: forwarder.clone(),
                via: via.iter().cloned().collect(),
                me_forwarding: *me_forwarding,
            }),
            _ => None,
        })
        .await
    }
}

fn set(names: &[&str]) -> HashSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forwarder_is_chosen_announced_and_handed_over() {
    // 솔이 공유한다. 화면 한 줄에 3Mbps(넉넉히 3.75Mbps)라 솔의 4Mbps로는 한 명에게만 보낼 수 있다.
    let people: [(&str, u64); 4] = [("솔", 4), ("민", 20), ("준", 50), ("하", 10)];
    let url = start_server().await;
    let ids: Vec<Arc<Identity>> = people
        .iter()
        .map(|_| Arc::new(Identity::generate().unwrap()))
        .collect();
    let mut m: Vec<Member> = Vec::new();
    for (i, (name, mbps)) in people.iter().enumerate() {
        let mut friends = Friends::default();
        for (j, (other, _)) in people.iter().enumerate() {
            if i != j {
                friends.add(other, ids[j].public_key()).unwrap();
            }
        }
        let config = CallConfig {
            server_url: url.clone(),
            room: "relay-room".into(),
            ice_servers: vec![],
            audio: AudioMode::Synthetic,
            share: jojal_core::quality::ShareSettings {
                max_bitrate_bps: 3 * MBPS,
                max_bitrate_auto: false,
                upload_bps: Some(mbps * MBPS),
                codec: jojal_core::quality::ShareCodec::Vp8,
                ..Default::default()
            },
            hide_ip: false,
        };
        let (handle, events) = start_call(ids[i].clone(), friends, config)
            .await
            .expect("통화 시작");
        m.push(Member {
            name,
            handle,
            events,
            connected: HashSet::new(),
            log: vec![],
        });
    }
    for member in m.iter_mut() {
        member.wait_connected(3).await;
    }

    // 서로 업로드를 알려 준다.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let ups = m[0].handle.uplinks().await.unwrap();
        let known: HashMap<String, u64> = ups
            .iter()
            .filter_map(|p| p.uplink.map(|u| (p.name.clone(), u.bps / MBPS)))
            .collect();
        if known.len() == 4 {
            assert_eq!(known["나"], 4);
            assert_eq!(known["준"], 50);
            assert!(ups
                .iter()
                .all(|p| p.uplink.unwrap().basis == UplinkBasis::Set));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "업로드를 다 받지 못함: {ups:?}"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    // 솔이 공유를 켜면 업로드가 가장 큰 준이 포워더가 된다. 솔은 준에게만 보내고 준이 민·하에게.
    m[0].handle
        .start_share(CaptureConfig {
            target: CaptureTarget::TestPattern {
                width: 640,
                height: 360,
            },
            fps: 15,
            max_size: (1920, 1080),
            include_cursor: false,
            audio: false,
        })
        .unwrap();
    let p = m[0].wait_plan(Some("준")).await;
    assert_eq!(p.via, set(&["민", "하"]));
    for viewer in m.iter_mut().skip(1) {
        let me_forwarding = viewer.name == "준";
        let p = viewer
            .wait_plan(Some(if me_forwarding { "나" } else { "준" }))
            .await;
        assert_eq!(p.sharer, "솔");
        assert_eq!(p.me_forwarding, me_forwarding, "{}", viewer.name);
        let mut via = set(&["민", "하"]);
        if via.remove(viewer.name) {
            via.insert("나".into());
        }
        assert_eq!(p.via, via, "{}", viewer.name);
    }

    // 준이 나가면 기다리지 않고 다음으로 큰 민에게 넘긴다.
    let jun = m.remove(2);
    jun.handle.hang_up().await;
    let p = m[0].wait_plan(Some("민")).await;
    assert_eq!(p.via, set(&["하"]));
    let p = m[1].wait_plan(Some("나")).await;
    assert!(p.me_forwarding);
    assert_eq!(p.via, set(&["하"]));
    let p = m[2].wait_plan(Some("민")).await;
    assert_eq!(p.via, set(&["나"]));

    // 공유를 멈추면 계획도 끝난다 (다시 켜면 새로 정한다).
    m[0].handle.stop_share();
    m[1].wait_for("공유 끝", 10, |e| {
        matches!(e, CallEvent::RemoteShare { sharing: false, .. }).then_some(())
    })
    .await;

    for member in m {
        member.handle.hang_up().await;
    }
}

/// 업로드를 정하지 않으면 통화 중에 잰다: 영상을 보내는 동안은 "잰 값"이 된다.
/// (CI의 Mac 가상 머신은 CPU가 느려 720p도 1Mbps 아래로 보낼 때가 있다.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn uplink_is_measured_while_sharing() {
    let url = start_server().await;
    let ids: Vec<Arc<Identity>> = (0..2)
        .map(|_| Arc::new(Identity::generate().unwrap()))
        .collect();
    let names = ["솔", "민"];
    let mut m: Vec<Member> = Vec::new();
    for i in 0..2 {
        let mut friends = Friends::default();
        friends.add(names[1 - i], ids[1 - i].public_key()).unwrap();
        let config = CallConfig {
            server_url: url.clone(),
            room: "uplink-room".into(),
            ice_servers: vec![],
            audio: AudioMode::Synthetic,
            share: jojal_core::quality::ShareSettings {
                codec: jojal_core::quality::ShareCodec::Vp8,
                ..Default::default()
            },
            hide_ip: false,
        };
        let (handle, events) = start_call(ids[i].clone(), friends, config)
            .await
            .expect("통화 시작");
        m.push(Member {
            name: names[i],
            handle,
            events,
            connected: HashSet::new(),
            log: vec![],
        });
    }
    for member in m.iter_mut() {
        member.wait_connected(1).await;
    }
    m[0].handle
        .start_share(CaptureConfig {
            target: CaptureTarget::TestPattern {
                width: 1280,
                height: 720,
            },
            fps: 30,
            max_size: (1920, 1080),
            include_cursor: false,
            audio: false,
        })
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let mine = m[0].handle.uplinks().await.unwrap()[0].uplink;
        let theirs = m[1].handle.uplinks().await.unwrap();
        let sent = m[0]
            .handle
            .stats()
            .await
            .unwrap()
            .first()
            .and_then(|p| p.stats.send_line());
        eprintln!(
            "솔 업로드 {mine:?}, 민이 아는 값 {:?}, 솔이 보내는 화면 {sent:?}",
            theirs.get(1)
        );
        if let Some(u) = mine {
            if u.basis == UplinkBasis::Measured
                && theirs.get(1).and_then(|p| p.uplink).map(|x| x.basis)
                    == Some(UplinkBasis::Measured)
            {
                // 느린 컴퓨터에서는 추정값이 시작값(1Mbps) 바로 아래에 머물기도 한다.
                // 그래서 "잰 값"으로 치는 문턱(relay.rs의 200kbps)보다 큰지만 본다.
                assert!(u.bps >= MBPS / 5, "{u:?}");
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "영상을 보내는 동안 잰 값이 나오지 않음"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    for member in m {
        member.handle.hang_up().await;
    }
}

/// 공유하는 사람의 업로드가 모자란데 후보들의 업로드가 "대략" 값뿐이면, 한 명씩 짧게 재서
/// "잰 값"으로 바꾼다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rough_candidates_are_probed() {
    let url = start_server().await;
    let names = ["솔", "민", "하"];
    let ids: Vec<Arc<Identity>> = names
        .iter()
        .map(|_| Arc::new(Identity::generate().unwrap()))
        .collect();
    let mut m: Vec<Member> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let mut friends = Friends::default();
        for (j, other) in names.iter().enumerate() {
            if i != j {
                friends.add(other, ids[j].public_key()).unwrap();
            }
        }
        let config = CallConfig {
            server_url: url.clone(),
            room: "probe-room".into(),
            ice_servers: vec![],
            audio: AudioMode::Synthetic,
            share: jojal_core::quality::ShareSettings {
                max_bitrate_bps: 3 * MBPS,
                max_bitrate_auto: false,
                // 솔만 업로드를 정한다 (한 명에게만 보낼 수 있음). 민·하는 통화 중에 잰다.
                upload_bps: (i == 0).then_some(4 * MBPS),
                codec: jojal_core::quality::ShareCodec::Vp8,
                ..Default::default()
            },
            hide_ip: false,
        };
        let (handle, events) = start_call(ids[i].clone(), friends, config)
            .await
            .expect("통화 시작");
        m.push(Member {
            name,
            handle,
            events,
            connected: HashSet::new(),
            log: vec![],
        });
    }
    for member in m.iter_mut() {
        member.wait_connected(2).await;
    }
    // 민·하의 업로드가 (대략 값이라도) 솔에게 알려질 때까지
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while m[0]
        .handle
        .uplinks()
        .await
        .unwrap()
        .iter()
        .any(|p| p.uplink.is_none())
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "업로드를 다 받지 못함"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    m[0].handle
        .start_share(CaptureConfig {
            target: CaptureTarget::TestPattern {
                width: 640,
                height: 360,
            },
            fps: 15,
            max_size: (1920, 1080),
            include_cursor: false,
            audio: false,
        })
        .unwrap();
    // 30초 안에 민·하 모두 "잰 값"이 된다 (한 명씩 2MB).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let ups = m[0].handle.uplinks().await.unwrap();
        let measured: Vec<_> = ups
            .iter()
            .filter(|p| !p.me)
            .filter_map(|p| {
                p.uplink
                    .filter(|u| u.basis == UplinkBasis::Measured)
                    .map(|u| (p.name.clone(), u.bps))
            })
            .collect();
        if measured.len() == 2 {
            eprintln!("잰 업로드: {measured:?}");
            // 처음 4분의 1을 뺀 1.5MB가 위의 30초 안에 왔으니, 아무리 느린 기기라도 이보다는 크다.
            const LEAST: u64 = 2 * 1024 * 1024 * 3 / 4 * 8 / 30;
            assert!(measured.iter().all(|(_, bps)| *bps > LEAST), "{measured:?}");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "후보 업로드를 재지 못함: {ups:?}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // 후보도 자기 업로드를 "잰 값"으로 안다.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while m[1].handle.uplinks().await.unwrap()[0]
        .uplink
        .map(|u| u.basis)
        != Some(UplinkBasis::Measured)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "민이 잰 값을 받지 못함"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    for member in m {
        member.handle.hang_up().await;
    }
}
