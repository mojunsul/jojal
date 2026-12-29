//! 한 통화에서 한 사람만 화면을 공유한다 (이슈 #215). 시그널링 서버를 이 프로세스 안에서 띄우고
//! 여러 명이 실제로 이어진 채, 거의 동시에 시작해도 모두가 같은 한 사람을 보는지 본다.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle};
use jojal_core::capture::{CaptureConfig, CaptureTarget};
use jojal_core::profile::Friends;
use jojal_core::Identity;
use tokio::sync::mpsc::UnboundedReceiver;

struct Member {
    name: &'static str,
    handle: CallHandle,
    events: UnboundedReceiver<CallEvent>,
    /// 채팅까지 이어진 친구
    ready: HashSet<String>,
    /// 지금 화면을 보여 주는 친구
    shown: Option<String>,
    /// 내 공유가 멈춘 까닭
    stopped: Vec<Option<String>>,
}

impl Member {
    fn read_events(&mut self) {
        while let Ok(ev) = self.events.try_recv() {
            match ev {
                CallEvent::ChatReady { name } => {
                    self.ready.insert(name);
                }
                CallEvent::RemoteShare { name, sharing } => {
                    if sharing {
                        assert_eq!(self.shown, None, "{}: 두 명이 함께 보임", self.name);
                        self.shown = Some(name);
                    } else {
                        assert_eq!(self.shown.take(), Some(name));
                    }
                }
                CallEvent::ShareStopped { reason } => self.stopped.push(reason),
                _ => {}
            }
        }
    }
}

const NAMES: [&str; 4] = ["가", "나", "다", "라"];

/// 서로 이어진 방. `friends(i, j)`가 참인 둘만 친구다.
async fn group(n: usize, friends: impl Fn(usize, usize) -> bool) -> Vec<Member> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(jojal_signaling::serve(
        listener,
        jojal_signaling::ServerConfig::default(),
    ));
    let ids: Vec<Arc<Identity>> = (0..n)
        .map(|_| Arc::new(Identity::generate().unwrap()))
        .collect();
    let mut all = Vec::new();
    for i in 0..n {
        let mut known = Friends::default();
        for j in (0..n).filter(|j| *j != i && friends(i, *j)) {
            known.add(NAMES[j], ids[j].public_key()).unwrap();
        }
        let config = CallConfig {
            server_url: url.clone(),
            room: "한-사람".into(),
            ice_servers: vec![],
            audio: AudioMode::Synthetic,
            share: Default::default(),
            hide_ip: false,
        };
        let (handle, events) = start_call(ids[i].clone(), known, config).await.unwrap();
        all.push(Member {
            name: NAMES[i],
            handle,
            events,
            ready: HashSet::new(),
            shown: None,
            stopped: vec![],
        });
    }
    until("모두 이어짐", &mut all, |all| {
        (0..n).all(|i| all[i].ready.len() == (0..n).filter(|j| *j != i && friends(i, *j)).count())
    })
    .await;
    all
}

/// 모두의 알림을 읽으며 `ok`가 될 때까지 기다린다.
async fn until(what: &str, all: &mut [Member], ok: impl Fn(&[Member]) -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        all.iter_mut().for_each(Member::read_events);
        if ok(all) {
            return;
        }
        let now: Vec<_> = all
            .iter()
            .map(|m| (m.name, m.handle.is_sharing(), &m.shown))
            .collect();
        assert!(Instant::now() < end, "기다려도 안 됨: {what}. 지금 {now:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn pattern() -> CaptureConfig {
    CaptureConfig {
        target: CaptureTarget::TestPattern {
            width: 320,
            height: 180,
        },
        fps: 10,
        ..CaptureConfig::default()
    }
}

/// 공유하는 사람이 정확히 한 명이고 나머지(그 사람과 이어진)는 모두 그 사람을 보는지.
fn settled(all: &[Member]) -> Option<usize> {
    let mut sharing = (0..all.len()).filter(|i| all[*i].handle.is_sharing());
    let (one, more) = (sharing.next()?, sharing.next());
    let ok = more.is_none()
        && all.iter().enumerate().all(|(i, m)| {
            let sees = m.ready.contains(all[one].name);
            m.shown.as_deref() == (i != one && sees).then_some(all[one].name)
        });
    ok.then_some(one)
}

/// 보내는 중인 알림이 더 없도록 잠깐 두어도 그대로인지.
async fn stays(all: &mut [Member], who: usize) {
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        all.iter_mut().for_each(Member::read_events);
        assert_eq!(settled(all), Some(who));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_person_shares_at_a_time() {
    let mut all = group(4, |_, _| true).await;

    // 한 명이 공유하면 나머지는 시작할 수 없다.
    all[0].handle.start_share(pattern()).unwrap();
    until("가의 공유", &mut all, |all| settled(all) == Some(0)).await;
    for m in &all[1..] {
        let e = m.handle.start_share(pattern()).unwrap_err();
        assert_eq!(e.to_string(), "가 님이 공유하고 있어요");
    }
    stays(&mut all, 0).await;

    // 멈추면 다른 사람이 시작할 수 있다.
    all[0].handle.stop_share();
    until("가가 멈춤", &mut all, |all| {
        // 내가 멈췄다는 알림까지 기다려야 다음 판의 것으로 여기지 않는다.
        !all[0].stopped.is_empty() && all.iter().all(|m| m.shown.is_none())
    })
    .await;

    // 셋이 거의 동시에 누른다. 여러 번 해도 늘 한 명만 남고 모두가 그 사람을 본다.
    for round in 0..8 {
        all.iter_mut().for_each(|m| m.stopped.clear());
        std::thread::scope(|s| {
            for m in &all[1..] {
                s.spawn(|| {
                    // 앞의 알림이 먼저 닿았으면 거절될 수도 있다.
                    let _ = m.handle.start_share(pattern());
                });
            }
        });
        until("한 명만 남음", &mut all, |all| settled(all).is_some()).await;
        let one = settled(&all).unwrap();
        stays(&mut all, one).await;
        for (i, m) in all.iter().enumerate() {
            for why in &m.stopped {
                let why = why.as_deref().unwrap_or_default();
                let given_way = why.ends_with("이 먼저 공유하고 있어요");
                assert!(i != one && given_way, "{} {why:?}", m.name);
            }
        }
        println!("{round}: {}", all[one].name);
        all[one].handle.stop_share();
        until("다시 빈자리", &mut all, |all| {
            !all[one].stopped.is_empty()
                && all
                    .iter()
                    .all(|m| m.shown.is_none() && !m.handle.is_sharing())
        })
        .await;
    }

    // 공유하던 사람이 나가면 다시 시작할 수 있다.
    all[1].handle.start_share(pattern()).unwrap();
    until("나의 공유", &mut all, |all| settled(all) == Some(1)).await;
    let gone = all.remove(1);
    gone.handle.hang_up().await;
    until("나가 나감", &mut all, |all| {
        all.iter().all(|m| m.shown.is_none())
    })
    .await;
    all[2].handle.start_share(pattern()).unwrap();
    until("라의 공유", &mut all, |all| {
        all[2].handle.is_sharing() && all[..2].iter().all(|m| m.shown.as_deref() == Some("라"))
    })
    .await;
    for m in all {
        m.handle.hang_up().await;
    }
}

/// 가와 나는 서로 친구가 아니라 이어지지 않는다. 둘을 다 보는 다가 나중 사람에게 알려 준다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn people_who_cannot_see_each_other_still_share_one_at_a_time() {
    let mut all = group(3, |i, j| i + j != 1).await;
    for (first, second) in [(0, 1), (1, 0)] {
        all.iter_mut().for_each(|m| m.stopped.clear());
        all[first].handle.start_share(pattern()).unwrap();
        until("먼저 한 사람", &mut all, |all| {
            settled(all) == Some(first)
        })
        .await;
        all[second].handle.start_share(pattern()).unwrap();
        until("나중 사람이 멈춤", &mut all, |all| {
            !all[second].stopped.is_empty() && settled(all) == Some(first)
        })
        .await;
        let why = Some("다른 사람이 먼저 공유하고 있어요".to_owned());
        assert_eq!(all[second].stopped, [why]);
        stays(&mut all, first).await;
        all[first].handle.stop_share();
        until("빈자리", &mut all, |all| all[2].shown.is_none()).await;
    }
    for m in all {
        m.handle.hang_up().await;
    }
}
