//! 연결이 끝나면 그 친구의 소리와 영상을 읽던 쪽도 끝나는지 본다 (#238).
//!
//! 끝나지 않으면 읽던 태스크가 트랙과 통화 엔진을 붙잡아, 앱을 켜 둔 채 통화를 거듭할 때마다
//! 스레드와 메모리가 쌓인다.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle};
use jojal_core::capture::{CaptureConfig, CaptureTarget};
use jojal_core::profile::Friends;
use jojal_core::quality::ShareSettings;
use jojal_core::Identity;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::timeout;

const NAMES: [&str; 3] = ["가가", "나나", "다다"];
const WAIT: Duration = Duration::from_secs(40);

/// 스레드 수를 세는 시험이 다른 시험의 스레드를 함께 세지 않게 하나씩 돌린다.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn start_server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let config = jojal_signaling::ServerConfig::default();
    tokio::spawn(jojal_signaling::serve(listener, config));
    format!("ws://{addr}")
}

/// 읽는 태스크에서 일어난 일.
#[derive(Debug, PartialEq, Clone)]
enum Seen {
    Connected(String),
    Forwarding(String),
    /// (누구의 무엇)을 읽기 시작함, 첫 프레임이 옴, 끝남
    Open(String),
    Frame(String),
    End(String),
}

struct Member {
    handle: CallHandle,
    seen: UnboundedReceiver<Seen>,
    log: Vec<Seen>,
}

/// 앱처럼 자리마다 태스크 하나가 `None`이 올 때까지 읽는다.
macro_rules! read {
    ($tx:expr, $name:expr, $out:expr) => {{
        let (tx, name, mut out): (UnboundedSender<Seen>, String, _) = ($tx.clone(), $name, $out);
        let _ = tx.send(Seen::Open(name.clone()));
        tokio::spawn(async move {
            let mut first = true;
            while out.next_frame().await.is_some() {
                if std::mem::take(&mut first) {
                    let _ = tx.send(Seen::Frame(name.clone()));
                }
            }
            drop(out);
            let _ = tx.send(Seen::End(name));
        });
    }};
}

async fn read_all(mut events: UnboundedReceiver<CallEvent>, tx: UnboundedSender<Seen>) {
    let mut screens: HashMap<String, usize> = HashMap::new();
    while let Some(ev) = events.recv().await {
        match ev {
            CallEvent::Connected { name, .. } => {
                let _ = tx.send(Seen::Connected(name));
            }
            CallEvent::RelayPlan {
                forwarder: Some(f), ..
            } => {
                let _ = tx.send(Seen::Forwarding(f));
            }
            CallEvent::RemoteAudio { name, audio } => read!(tx, format!("{name} 목소리"), audio),
            CallEvent::RemoteShareAudio { name, audio } => {
                read!(tx, format!("{name} 공유 소리"), audio)
            }
            CallEvent::RemoteCameraVideo { name, video } => {
                read!(tx, format!("{name} 카메라"), video)
            }
            CallEvent::RemoteVideo { name, video } => {
                // 두 번째부터는 포워더를 거쳐 오는 화면이다
                let n = screens.entry(name.clone()).or_default();
                *n += 1;
                read!(tx, format!("{name} 화면{n}"), video)
            }
            _ => {}
        }
    }
}

impl Member {
    async fn join(url: &str, ids: &[Arc<Identity>], me: usize, upload_bps: Option<u64>) -> Member {
        let mut friends = Friends::default();
        for (i, id) in ids.iter().enumerate() {
            if i != me {
                friends.add(NAMES[i], id.public_key()).unwrap();
            }
        }
        let config = CallConfig {
            server_url: url.into(),
            room: "readers".into(),
            ice_servers: vec![],
            audio: AudioMode::Synthetic,
            share: ShareSettings {
                codec: jojal_core::quality::ShareCodec::Vp8,
                upload_bps,
                ..Default::default()
            },
            hide_ip: false,
        };
        let (handle, events) = start_call(ids[me].clone(), friends, config).await.unwrap();
        let (tx, seen) = unbounded_channel();
        tokio::spawn(read_all(events, tx));
        Member {
            handle,
            seen,
            log: vec![],
        }
    }

    /// `what`이 모두 일어날 때까지 기다린다 (이미 일어난 것도 친다).
    async fn wait(&mut self, what: &[Seen]) {
        let done = timeout(WAIT, async {
            while !what.iter().all(|w| self.log.contains(w)) {
                match self.seen.recv().await {
                    Some(s) => self.log.push(s),
                    None => std::future::pending().await,
                }
            }
        });
        if done.await.is_err() {
            panic!("{what:?} 가운데 오지 않은 것이 있음. 온 것: {:?}", self.log);
        }
    }

    fn so_far(&mut self) -> &[Seen] {
        while let Ok(s) = self.seen.try_recv() {
            self.log.push(s);
        }
        &self.log
    }
}

fn share() -> CaptureConfig {
    CaptureConfig {
        target: CaptureTarget::TestPattern {
            width: 320,
            height: 240,
        },
        fps: 15,
        ..Default::default()
    }
}

fn identities(n: usize) -> Vec<Arc<Identity>> {
    (0..n)
        .map(|_| Arc::new(Identity::generate().unwrap()))
        .collect()
}

fn ends(name: &str) -> Vec<Seen> {
    ["목소리", "공유 소리", "화면1", "카메라"]
        .map(|what| Seen::End(format!("{name} {what}")))
        .to_vec()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn readers_end_when_a_friend_leaves_and_when_i_leave() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let url = start_server().await;
    let ids = identities(3);
    let mut m = Vec::new();
    for i in 0..3 {
        m.push(Member::join(&url, &ids, i, None).await);
    }
    for (i, member) in m.iter_mut().enumerate() {
        let others = (0..3).filter(|j| *j != i);
        let want: Vec<_> = others.map(|j| Seen::Connected(NAMES[j].into())).collect();
        member.wait(&want).await;
    }
    let (mut c, mut b, a) = (m.pop().unwrap(), m.pop().unwrap(), m.pop().unwrap());

    // 공유를 껐다 켜는 동안은 끝나지 않고, 같은 자리로 다시 온다.
    let first = [Seen::Frame("가가 화면1".into())];
    tokio::task::block_in_place(|| a.handle.start_share(share())).unwrap();
    b.wait(&first).await;
    a.handle.stop_share();
    tokio::time::sleep(Duration::from_secs(1)).await;
    tokio::task::block_in_place(|| a.handle.start_share(share())).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let ended = |s: &Seen| matches!(s, Seen::End(_));
    assert!(!b.so_far().iter().any(ended), "{:?}", b.log);

    // 친구가 나가면 그 친구 것만 끝난다.
    a.handle.hang_up().await;
    b.wait(&ends(NAMES[0])).await;
    c.wait(&ends(NAMES[0])).await;
    assert!(
        !b.log.iter().any(|s| ends(NAMES[2]).contains(s)),
        "{:?}",
        b.log
    );

    // 내가 나가도 끝난다.
    let Member { handle, seen, log } = b;
    handle.hang_up().await;
    let mut seen = seen;
    let mut log = log;
    let all = timeout(WAIT, async {
        while let Some(s) = seen.recv().await {
            log.push(s);
        }
    });
    all.await.expect("내가 나간 뒤에도 읽는 태스크가 남음");
    assert!(ends(NAMES[2]).iter().all(|e| log.contains(e)), "{log:?}");
    c.handle.hang_up().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_screen_that_came_through_a_friend_ends_with_that_friend() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let url = start_server().await;
    let ids = identities(3);
    let uploads = [1_000_000, 100_000_000, 2_000_000];
    let mut m = Vec::new();
    for (i, upload) in uploads.into_iter().enumerate() {
        m.push(Member::join(&url, &ids, i, Some(upload)).await);
    }
    for (i, member) in m.iter_mut().enumerate() {
        let others = (0..3).filter(|j| *j != i);
        let want: Vec<_> = others.map(|j| Seen::Connected(NAMES[j].into())).collect();
        member.wait(&want).await;
    }
    let (mut c, b, a) = (m.pop().unwrap(), m.pop().unwrap(), m.pop().unwrap());
    tokio::task::block_in_place(|| a.handle.start_share(share())).unwrap();
    c.wait(&[
        Seen::Forwarding(NAMES[1].into()),
        Seen::Frame("가가 화면2".into()),
    ])
    .await;
    b.handle.hang_up().await;
    c.wait(&[Seen::End("가가 화면2".into())]).await;
    assert!(
        !c.log.contains(&Seen::End("가가 화면1".into())),
        "{:?}",
        c.log
    );
    a.handle.hang_up().await;
    c.handle.hang_up().await;
}

/// 이 프로세스의 스레드 수. Linux에서만 쉽게 셀 수 있다.
#[cfg(target_os = "linux")]
fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn calls_leave_no_threads_behind() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let url = start_server().await;
    let ids = identities(2);
    let mut after = Vec::new();
    for _ in 0..6 {
        let mut a = Member::join(&url, &ids, 0, None).await;
        let mut b = Member::join(&url, &ids, 1, None).await;
        a.wait(&[Seen::Connected(NAMES[1].into())]).await;
        b.wait(&[Seen::Connected(NAMES[0].into())]).await;
        a.handle.hang_up().await;
        b.handle.hang_up().await;
        // libwebrtc 스레드가 정리될 시간 (보내는 줄의 콜백은 1초 더 잡고 있다: #223)
        tokio::time::sleep(Duration::from_millis(2500)).await;
        after.push(threads());
    }
    // 첫 통화에서 한 번만 생기는 스레드는 뺀다. 남으면 통화마다 셋씩(두 사람이니 여섯) 는다.
    assert!(
        after[5] <= after[1] + 2,
        "통화가 끝날 때마다 스레드 수: {after:?}"
    );
}
