//! 화면 공유 포워딩(M5): 공유하는 사람의 업로드가 모자라면 포워더가 화면을 암호문 그대로 넘기고,
//! 공유하는 사람은 그 시청자들에게 직접 보내기를 멈추는지, 포워더가 나가면 다음 포워더로 넘어가
//! 화면이 계속 오는지 본다.
//!
//! 이 컴퓨터 안의 연결은 업로드가 사실상 끝이 없으므로 참가자마다 업로드를 직접 정한다.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle, RemoteVideo};
use jojal_core::capture::{CaptureConfig, CaptureTarget};
use jojal_core::profile::Friends;
use jojal_core::quality::ShareCodec;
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
    /// 이름별로 받은(디코딩한) 화면 프레임 수. 포워더를 거쳐 와도 공유한 사람 이름으로 센다.
    frames: HashMap<String, Arc<AtomicUsize>>,
    log: Vec<String>,
}

fn count(video: RemoteVideo, counter: Arc<AtomicUsize>) {
    tokio::spawn(async move {
        let mut video = video;
        while video.next_frame().await.is_some() {
            counter.fetch_add(1, Ordering::Relaxed);
        }
    });
}

impl Member {
    fn handle_event(&mut self, ev: CallEvent) -> Option<CallEvent> {
        self.log.push(format!("{ev:?}"));
        match ev {
            CallEvent::Connected { name, elapsed } => {
                self.connected.insert(name.clone());
                Some(CallEvent::Connected { name, elapsed })
            }
            CallEvent::RemoteVideo { name, video } => {
                let c = self.frames.entry(name).or_default().clone();
                count(video, c);
                None
            }
            other => Some(other),
        }
    }

    async fn wait_for<T>(
        &mut self,
        what: &str,
        secs: u64,
        mut pred: impl FnMut(&CallEvent) -> Option<T>,
    ) -> T {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match timeout(left, self.events.recv()).await {
                Ok(Some(ev)) => {
                    if let Some(ev) = self.handle_event(ev) {
                        if let Some(t) = pred(&ev) {
                            return t;
                        }
                    }
                }
                _ => panic!("{} {what} 대기 실패. 이벤트: {:#?}", self.name, self.log),
            }
        }
    }

    /// 이벤트를 처리하며 `d`만큼 기다린다 (화면 출구를 챙기려고).
    async fn pump(&mut self, d: Duration) {
        let deadline = tokio::time::Instant::now() + d;
        while let Ok(Some(ev)) = timeout(
            deadline.saturating_duration_since(tokio::time::Instant::now()),
            self.events.recv(),
        )
        .await
        {
            self.handle_event(ev);
        }
    }

    fn frames_of(&self, name: &str) -> usize {
        self.frames
            .get(name)
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    async fn wait_plan(&mut self, forwarder: &str) {
        let want = forwarder.to_owned();
        self.wait_for(&format!("포워더 {want} 계획"), 30, |e| match e {
            CallEvent::RelayPlan {
                forwarder: Some(f), ..
            } if *f == want => Some(()),
            _ => None,
        })
        .await
    }

    /// 친구별로 내가 보내는 화면 비트레이트 (bps). `stats()`는 지난번 부른 뒤의 평균이다.
    async fn send_bps(&self) -> HashMap<String, f64> {
        self.handle
            .stats()
            .await
            .unwrap()
            .into_iter()
            .map(|p| {
                let bps = p.stats.video_send.map(|v| v.bitrate_bps).unwrap_or(0.0);
                (p.name, bps)
            })
            .collect()
    }
}

/// `bps`로 나가는 연결이 화면을 보내는 중인지. `source`는 공유자가 포워더에게 보내는 양이다.
///
/// 시험 영상의 양은 기기 속도에 따라 몇 배씩 달라져서 절대값으로 가르지 않는다. 포워더는 받은 암호문을
/// 그대로 넘기므로 `source`와 비슷한 양이 나가고, 멈춘 연결은 0에 가깝다.
fn is_sending(bps: f64, source: f64) -> bool {
    bps > source / 4.0
}

/// 이슈 #122: 넘기기는 됐는데 느린 Mac CI라 양이 적어서 실패했던 값들.
#[test]
fn slow_machine_numbers_still_count_as_sending() {
    // (공유자 → 포워더, 포워더 → 보는 사람)
    for (source, relayed) in [
        (48_960.0, 49_083.0),
        (91_773.0, 79_915.0),
        (12_000.0, 9_000.0),
    ] {
        assert!(is_sending(relayed, source), "{source} → {relayed}");
    }
    // 멈춘 연결은 0이거나, 화면 없이 오가는 조금뿐이다.
    for (source, idle) in [(48_960.0, 0.0), (217_000.0, 20_000.0), (0.0, 0.0)] {
        assert!(!is_sending(idle, source), "{source} → {idle}");
    }
}

async fn pump_all(m: &mut [Member], d: Duration) {
    let futs = m.iter_mut().map(|x| x.pump(d));
    futures_util::future::join_all(futs).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn forwarder_relays_ciphertext_and_hands_over() {
    relay_and_hand_over(ShareCodec::Vp8).await;
}

/// 하드웨어 인코더가 없는 사람은 협상한 첫 코덱(H.264)이 아니라 VP9로 보낸다. 포워더도 그대로 넘긴다 (#199).
/// CI의 Mac 가상 머신은 H.264 하드웨어 인코더가 자주 멎어 돌리지 않는다.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn forwarder_relays_the_codec_the_sharer_picked() {
    relay_and_hand_over(ShareCodec::Auto).await;
}

async fn relay_and_hand_over(codec: ShareCodec) {
    let _ = env_logger::builder().is_test(true).try_init();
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
            room: "forward-room".into(),
            ice_servers: vec![],
            audio: AudioMode::Synthetic,
            share: jojal_core::quality::ShareSettings {
                // 화면 크기와 상관없이 한 줄에 3Mbps로 본다 (자동 상한이면 작은 시험 영상에서 줄어든다).
                max_bitrate_bps: 3 * MBPS,
                max_bitrate_auto: false,
                upload_bps: Some(mbps * MBPS),
                codec,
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
            frames: HashMap::new(),
            log: vec![],
        });
    }
    for member in m.iter_mut() {
        while member.connected.len() < 3 {
            member
                .wait_for("연결", 30, |e| {
                    matches!(e, CallEvent::Connected { .. }).then_some(())
                })
                .await;
        }
    }
    // 서로 업로드를 알 때까지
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
        pump_all(&mut m, Duration::from_millis(300)).await;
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
    for member in m.iter_mut().filter(|x| x.name != "준") {
        member.wait_plan("준").await;
    }
    m[2].wait_plan("나").await;
    // 포워더가 시작하고 솔이 직접 보내기를 멈출 때까지
    pump_all(&mut m, Duration::from_secs(4)).await;

    // 5초 동안: 모두 솔의 화면을 받고, 솔은 준에게만 보내고, 준이 민·하에게 넘긴다.
    // 느린 CI 기기(Mac)에서는 네 명이 한 기기에 있어 시험 영상이 초당 5장쯤까지 떨어진다.
    let before: Vec<usize> = m.iter().map(|x| x.frames_of("솔")).collect();
    let _ = m[0].send_bps().await;
    let _ = m[2].send_bps().await;
    pump_all(&mut m, Duration::from_secs(5)).await;
    let sol = m[0].send_bps().await;
    let jun = m[2].send_bps().await;
    for (i, member) in m.iter().enumerate().skip(1) {
        let got = member.frames_of("솔") - before[i];
        assert!(
            got >= 15,
            "{}가 5초 동안 솔의 화면을 {got}장만 받음: {:#?}",
            member.name,
            member.log
        );
    }
    let source = sol["준"];
    assert!(source > 0.0, "솔 → 준 {sol:?}");
    assert!(
        !is_sending(sol["민"], source) && !is_sending(sol["하"], source),
        "솔이 민·하에게 직접 보내기를 멈추지 않음: {sol:?}"
    );
    assert!(
        is_sending(jun["민"], source) && is_sending(jun["하"], source),
        "준이 넘기지 않음: {jun:?}, 솔 → 준 {source}"
    );
    eprintln!("솔이 보냄 {sol:?}, 준이 넘김 {jun:?}");

    // 준이 나가면 민이 이어서 넘긴다. 하는 계속 솔의 화면을 받는다.
    let jun_member = m.remove(2);
    jun_member.handle.hang_up().await;
    m[0].wait_plan("민").await;
    m[2].wait_plan("민").await;
    pump_all(&mut m, Duration::from_secs(4)).await;
    let before_ha = m[2].frames_of("솔");
    let _ = m[0].send_bps().await;
    let _ = m[1].send_bps().await;
    // 위와 같은 까닭으로 5초 동안 본다.
    pump_all(&mut m, Duration::from_secs(5)).await;
    let sol = m[0].send_bps().await;
    let min = m[1].send_bps().await;
    let got = m[2].frames_of("솔") - before_ha;
    eprintln!("교대 뒤 솔이 보냄 {sol:?}, 민이 넘김 {min:?}, 하가 받음 {got}");
    assert!(
        got >= 15,
        "교대 뒤 하가 5초 동안 {got}장만 받음: {:#?}",
        m[2].log
    );
    let source = sol["민"];
    assert!(source > 0.0, "솔 → 민 {sol:?}");
    assert!(
        !is_sending(sol["하"], source),
        "교대 뒤에도 솔이 하에게 직접 보냄: {sol:?}"
    );
    assert!(
        is_sending(min["하"], source),
        "민이 넘기지 않음: {min:?}, 솔 → 민 {source}"
    );

    // 공유를 멈추면 넘기기도 멈춘다.
    m[0].handle.stop_share();
    m[1].wait_for("공유 끝", 10, |e| {
        matches!(e, CallEvent::RemoteShare { sharing: false, .. }).then_some(())
    })
    .await;
    for member in m {
        member.handle.hang_up().await;
    }
}
