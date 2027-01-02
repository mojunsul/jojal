//! 통화 밖의 일(로비): 닉네임#태그로 친구가 되고, 전화를 걸고 받고, 통화 중에 초대한다.
//! 앱 여러 개가 켜진 것처럼 로비 여러 개를 띄워 실제 웹소켓으로 확인한다.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle};
use jojal_core::lobby::{
    new_room, start_lobby, CallPlace, IncomingCall, LobbyEvent, LobbyHandle, LobbyOptions,
    LobbyState, RingResult,
};
use jojal_core::profile::Profile;
use jojal_core::protocol::wire::{ClientMessage, ServerMessage};
use jojal_core::protocol::PROTOCOL_VERSION;
use jojal_core::{Identity, PublicKey};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

/// 켜져 있는 앱 하나.
struct App {
    id: Arc<Identity>,
    profile: Profile,
    lobby: LobbyHandle,
    events: UnboundedReceiver<LobbyEvent>,
    state: Option<LobbyState>,
    log: Vec<String>,
    _dir: tempfile::TempDir,
}

/// 이 컴퓨터에 켠 서버. 버리면 접속까지 모두 끊긴다.
struct Server(Option<tokio::runtime::Runtime>);

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(rt) = self.0.take() {
            rt.shutdown_background();
        }
    }
}

async fn server() -> (Server, String) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    rt.spawn(async move {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        jojal_signaling::serve(listener, Default::default()).await
    });
    (Server(Some(rt)), url)
}

impl App {
    fn start(nickname: &str, server: &str) -> Self {
        Self::open(nickname, server, tempfile::tempdir().unwrap())
    }

    /// 전에 쓰던 폴더로 다시 켠다.
    fn open(nickname: &str, server: &str, dir: tempfile::TempDir) -> Self {
        let profile = Profile::at(dir.path());
        let (id, _) = profile.load_or_create_identity().unwrap();
        let id = Arc::new(id);
        let mut social = profile.load_social();
        social.nickname = nickname.into();
        profile.save_social(&social).unwrap();
        let (lobby, events) = start_lobby(
            id.clone(),
            profile.clone(),
            LobbyOptions {
                default_nickname: "이름없음".into(),
                server: server.into(),
            },
        )
        .unwrap();
        Self {
            id,
            profile,
            lobby,
            events,
            state: None,
            log: vec![],
            _dir: dir,
        }
    }

    fn key(&self) -> PublicKey {
        self.id.public_key()
    }

    fn handle(&self) -> String {
        self.state.as_ref().unwrap().me.to_string()
    }

    /// `pick`이 값을 돌려줄 때까지 이벤트를 받는다. 상태는 따로 기억한다.
    async fn wait<T>(
        &mut self,
        what: &str,
        mut pick: impl FnMut(&LobbyEvent, &Option<LobbyState>) -> Option<T>,
    ) -> T {
        let result = timeout(Duration::from_secs(20), async {
            loop {
                let ev = self.events.recv().await.expect("로비가 끝남");
                match &ev {
                    LobbyEvent::State(s) => self.state = Some((**s).clone()),
                    other => self.log.push(format!("{other:?}")),
                }
                if let Some(v) = pick(&ev, &self.state) {
                    return v;
                }
            }
        })
        .await;
        match result {
            Ok(v) => v,
            Err(_) => panic!(
                "{what} 대기 실패. 상태: {:#?}\n이벤트: {:#?}",
                self.state, self.log
            ),
        }
    }

    async fn wait_state(&mut self, what: &str, ok: impl Fn(&LobbyState) -> bool) {
        if self.state.as_ref().is_some_and(&ok) {
            return;
        }
        self.wait(what, |_, s| s.as_ref().is_some_and(&ok).then_some(()))
            .await
    }

    async fn connected(&mut self) {
        self.wait_state("서버 접속", |s| s.connected).await
    }

    async fn sees_online(&mut self, name: &str) {
        self.wait_state(&format!("{name} 켜짐"), |s| {
            s.friends.iter().any(|f| f.name == name && f.online)
        })
        .await
    }

    async fn incoming(&mut self) -> IncomingCall {
        self.wait("전화", |e, _| match e {
            LobbyEvent::IncomingCall(c) => Some(c.clone()),
            _ => None,
        })
        .await
    }

    async fn ring_result(&mut self) -> RingResult {
        self.wait("전화 결과", |e, _| match e {
            LobbyEvent::Ring { result, .. } => Some(*result),
            _ => None,
        })
        .await
    }

    /// 잠깐 동안 `bad`에 맞는 이벤트가 오지 않아야 한다.
    async fn stays_quiet(&mut self, millis: u64, bad: impl Fn(&LobbyEvent) -> bool) {
        let end = tokio::time::Instant::now() + Duration::from_millis(millis);
        while let Ok(Some(ev)) = tokio::time::timeout_at(end, self.events.recv()).await {
            assert!(!bad(&ev), "오면 안 되는 이벤트: {ev:?}");
            if let LobbyEvent::State(s) = ev {
                self.state = Some(*s);
            }
        }
    }
}

/// a가 b의 닉네임#태그로 요청하고 b가 받아들인다.
async fn befriend(a: &mut App, b: &mut App) {
    a.connected().await;
    b.connected().await;
    let (a_name, b_name) = (nick(a), nick(b));
    a.lobby.add_friend(&b.handle()).unwrap();
    let person = b
        .wait("친구 요청", |e, _| match e {
            LobbyEvent::Request(p) => Some(p.clone()),
            _ => None,
        })
        .await;
    assert_eq!(person.handle.to_string(), a.handle());
    assert_eq!(person.key, a.key());
    b.lobby.answer_request(person.key, true);
    a.sees_online(&b_name).await;
    b.sees_online(&a_name).await;
}

fn nick(a: &App) -> String {
    a.state.as_ref().unwrap().me.nickname.clone()
}

async fn call(app: &App, server: &str, room: &str) -> Call {
    let (handle, events) = start_call(
        app.id.clone(),
        app.profile.load_friends().unwrap(),
        CallConfig {
            server_url: server.into(),
            room: room.into(),
            ice_servers: vec![],
            audio: AudioMode::Synthetic,
            share: Default::default(),
            hide_ip: false,
        },
    )
    .await
    .unwrap();
    Call {
        handle,
        events,
        log: vec![],
    }
}

struct Call {
    handle: CallHandle,
    events: UnboundedReceiver<CallEvent>,
    log: Vec<String>,
}

impl Call {
    async fn wait(&mut self, what: &str, pred: impl Fn(&CallEvent) -> bool) {
        let res = timeout(Duration::from_secs(30), async {
            while let Some(ev) = self.events.recv().await {
                self.log.push(format!("{ev:?}"));
                if pred(&ev) {
                    return true;
                }
            }
            false
        })
        .await;
        assert!(
            matches!(res, Ok(true)),
            "{what} 대기 실패. 이벤트: {:#?}",
            self.log
        );
    }

    async fn connected_to(&mut self, who: &str) {
        self.wait(
            &format!("{who} 연결"),
            |e| matches!(e, CallEvent::Connected { name, .. } if name == who),
        )
        .await
    }
}

fn place(room: &str, members: &[&str]) -> Option<CallPlace> {
    Some(CallPlace {
        room: room.into(),
        server_lost: false,
        members: members.iter().map(|m| m.to_string()).collect(),
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn friends_by_handle() {
    let (_s, url) = server().await;
    let mut a = App::start("동균", &url);
    let mut b = App::start("민수", &url);
    befriend(&mut a, &mut b).await;

    // 저장된 것은 서로의 공개키 전체다.
    assert_eq!(a.profile.load_friends().unwrap().friends[0].key, b.key());
    assert_eq!(b.profile.load_friends().unwrap().friends[0].key, a.key());
    a.wait_state("보낸 요청 비움", |s| s.sent.is_empty()).await;

    // b가 꺼지면 바로 꺼진 것으로 보인다.
    b.lobby.clone().shutdown().await;
    a.wait_state("민수 꺼짐", |s| !s.friends[0].online).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn request_waits_until_friend_app_opens_and_mutual_requests_match() {
    let (_s, url) = server().await;
    let mut a = App::start("가", &url);
    a.connected().await;
    // b의 앱이 켜지기 전에 닉네임#태그를 미리 안다고 하자.
    let mut b = App::start("나", "ws://127.0.0.1:1");
    b.wait_state("상태", |_| true).await;
    a.lobby.add_friend(&b.handle()).unwrap();
    a.wait_state("보낸 요청", |s| {
        s.sent.len() == 1 && !s.sent[0].delivered
    })
    .await;
    // b도 a에게 요청해 두면, 만나는 순간 수락 없이 친구가 된다.
    b.lobby.add_friend(&a.handle()).unwrap();
    b.wait_state("b가 보낸 요청", |s| s.sent.len() == 1).await;
    let App { lobby, _dir, .. } = b;
    lobby.shutdown().await;
    let mut b = App::open("나", &url, _dir);
    a.sees_online("나").await;
    b.sees_online("가").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn declined_and_blocked_people_stay_quiet() {
    let (_s, url) = server().await;
    let mut a = App::start("가", &url);
    let mut b = App::start("나", &url);
    a.connected().await;
    b.connected().await;
    a.lobby.add_friend(&b.handle()).unwrap();
    let is_request = |e: &LobbyEvent| matches!(e, LobbyEvent::Request(_));
    b.wait("친구 요청", |e, _| is_request(e).then_some(()))
        .await;
    b.lobby.answer_request(a.key(), false);
    // 거둔 뒤 다시 보내도 묻지 않는다.
    a.wait_state("보낸 요청", |s| s.sent.len() == 1).await;
    a.lobby
        .cancel_request(&a.state.as_ref().unwrap().sent[0].handle.clone());
    a.wait_state("요청 거둠", |s| s.sent.is_empty()).await;
    a.lobby.add_friend(&b.handle()).unwrap();
    a.wait_state("다시 보냄", |s| s.sent.iter().any(|s| s.delivered))
        .await;
    b.stays_quiet(1000, is_request).await;
    assert!(b.profile.load_friends().unwrap().friends.is_empty());

    // 마음이 바뀌어 b가 요청하면, a가 이미 요청해 둔 상태라 바로 친구가 된다.
    b.lobby.add_friend(&a.handle()).unwrap();
    b.sees_online("가").await;
    a.sees_online("나").await;

    // 차단하면 꺼진 것처럼 보이고, 전화도 요청도 오지 않는다.
    b.lobby.block(a.key());
    a.wait_state("나 꺼짐", |s| !s.friends[0].online).await;
    a.lobby.set_call(place("r", &[]));
    a.lobby.ring("나");
    assert_eq!(a.ring_result().await, RingResult::Offline);
    b.wait_state("차단 목록", |s| {
        s.friends.is_empty() && s.blocked == ["가"]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ring_answers_busy_cancel_and_glare() {
    let (_s, url) = server().await;
    let mut a = App::start("가", &url);
    let mut b = App::start("나", &url);
    befriend(&mut a, &mut b).await;

    // 거절
    a.lobby.set_call(place("room1", &[]));
    a.lobby.ring("나");
    let c = b.incoming().await;
    assert_eq!((c.name.as_str(), c.room.as_str()), ("가", "room1"));
    b.lobby.answer_call(&c.call, false);
    assert_eq!(a.ring_result().await, RingResult::Declined);

    // 받기 전에 끊음
    a.lobby.ring("나");
    let c = b.incoming().await;
    a.lobby.set_call(None);
    b.wait("끊긴 전화", |e, _| {
        matches!(e, LobbyEvent::CallMissed { call, .. } if *call == c.call).then_some(())
    })
    .await;

    // 다른 사람과 통화 중
    b.lobby.set_call(place("other", &["다"]));
    settle().await;
    a.lobby.set_call(place("room2", &[]));
    a.lobby.ring("나");
    assert_eq!(a.ring_result().await, RingResult::Busy);

    // 서로 동시에 걸면 한 방으로 모인다: 키가 큰 쪽이 옮겨 간다.
    b.lobby.set_call(place("room3", &[]));
    settle().await;
    a.lobby.ring("나");
    b.lobby.ring("가");
    let (mover, room) = if a.key() > b.key() {
        (&mut a, "room3")
    } else {
        (&mut b, "room2")
    };
    let info = mover
        .wait("옮겨 가기", |e, _| match e {
            LobbyEvent::JoinInstead(c) => Some(c.clone()),
            _ => None,
        })
        .await;
    assert_eq!(info.room, room);

    // 한쪽이 통화를 준비하는 사이에 상대 전화가 먼저 울린 경우에도 모인다.
    a.lobby.set_call(None);
    b.lobby.set_call(None);
    settle().await;
    a.lobby.set_call(place("room4", &[]));
    a.lobby.ring("나");
    b.incoming().await;
    b.lobby.set_call(place("room5", &[]));
    b.lobby.ring("가");
    let (mover, room) = if a.key() > b.key() {
        (&mut a, "room5")
    } else {
        (&mut b, "room4")
    };
    let info = mover
        .wait("옮겨 가기", |e, _| match e {
            LobbyEvent::JoinInstead(c) if c.room == room => Some(c.clone()),
            _ => None,
        })
        .await;
    assert_eq!(info.room, room);
}

/// 통화 중인 친구에게 계속 전화해도 알림은 1분에 다섯 번까지만 뜬다.
#[tokio::test(flavor = "multi_thread")]
async fn busy_friend_is_not_flooded_with_missed_calls() {
    let (_s, url) = server().await;
    let mut a = App::start("가", &url);
    let mut b = App::start("나", &url);
    befriend(&mut a, &mut b).await;
    b.lobby.set_call(place("other", &["다"]));
    settle().await;
    a.lobby.set_call(place("room1", &[]));
    for _ in 0..7 {
        a.lobby.ring("나");
        assert_eq!(a.ring_result().await, RingResult::Busy);
    }
    settle().await;
    let mut missed = 0;
    while let Ok(ev) = b.events.try_recv() {
        missed += usize::from(matches!(ev, LobbyEvent::MissedWhileBusy { .. }));
    }
    assert_eq!(missed, 5);
}

/// 서로 다른 앱에 시킨 일의 앞뒤를 맞추려고 잠깐 기다린다.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

/// 전화로 시작해 통화 중에 한 명을 더 부르고, 서로 모르던 두 사람이 소개로 친구가 되어 연결된 뒤,
/// 서버가 꺼져도 통화가 이어지는 것까지.
#[tokio::test(flavor = "multi_thread")]
async fn call_invite_introduce_and_survive_server_loss() {
    let (s, url) = server().await;
    let mut a = App::start("가", &url);
    let mut b = App::start("나", &url);
    let mut c = App::start("다", &url);
    befriend(&mut a, &mut b).await;
    befriend(&mut a, &mut c).await;

    // a가 b에게 전화
    let room = new_room().unwrap();
    let mut call_a = call(&a, &url, &room).await;
    a.lobby.set_call(place(&room, &[]));
    a.lobby.ring("나");
    let info = b.incoming().await;
    let mut call_b = call(&b, &url, &info.room).await;
    b.lobby.answer_call(&info.call, true);
    b.lobby.set_call(place(&info.room, &[]));
    assert_eq!(a.ring_result().await, RingResult::Accepted);
    call_a.connected_to("나").await;
    call_b.connected_to("가").await;
    a.lobby.set_call(place(&room, &["나"]));
    b.lobby.set_call(place(&room, &["가"]));

    // 통화 중에 c를 부름
    a.lobby.ring("다");
    let info = c.incoming().await;
    assert_eq!(info.others, 1);
    let mut call_c = call(&c, &url, &info.room).await;
    c.lobby.answer_call(&info.call, true);
    c.lobby.set_call(place(&room, &[]));
    call_a.connected_to("다").await;
    call_c.connected_to("가").await;

    // b와 c는 친구가 아니라 연결되지 않지만, a가 서로를 소개한다.
    a.lobby.set_call(place(&room, &["나", "다"]));
    let introduced = b
        .wait("소개", |e, _| match e {
            LobbyEvent::Introduced(p) => Some(p.clone()),
            _ => None,
        })
        .await;
    assert_eq!(introduced.key, c.key());
    assert_eq!(introduced.introduced_by.as_deref(), Some("가"));
    assert_eq!(introduced.handle.nickname, "다");
    assert!(b
        .profile
        .load_friends()
        .unwrap()
        .get(&introduced.key)
        .is_none());

    // b가 추가를 누르면 c에게 친구 요청이 가고, c가 수락하면 바로 연결된다.
    b.lobby.answer_introduction(introduced.key, true);
    let request = c
        .wait("친구 요청", |e, _| match e {
            LobbyEvent::Request(p) => Some(p.clone()),
            _ => None,
        })
        .await;
    c.wait_state("소개 대신 요청 하나만", |s| {
        s.introductions.is_empty() && s.requests.len() == 1
    })
    .await;
    c.lobby.answer_request(request.key, true);
    for (app, call) in [(&mut b, &call_b), (&mut c, &call_c)] {
        let (name, key) = app
            .wait("친구 됨", |e, _| match e {
                LobbyEvent::FriendAdded { name, key } if name != "가" => {
                    Some((name.clone(), *key))
                }
                _ => None,
            })
            .await;
        call.handle.add_friend(&name, key).unwrap();
    }
    let started = std::time::Instant::now();
    call_b.connected_to("다").await;
    call_c.connected_to("나").await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "친구가 된 뒤 바로 연결되어야 함: {:?}",
        started.elapsed()
    );

    // 서버가 꺼져도 채팅이 오간다.
    call_b
        .wait(
            "채팅 열림",
            |e| matches!(e, CallEvent::ChatReady { name } if name == "다"),
        )
        .await;
    drop(s);
    call_b
        .wait("서버 꺼짐 안내", |e| {
            matches!(e, CallEvent::ServerLost)
        })
        .await;
    call_c
        .wait("서버 꺼짐 안내", |e| {
            matches!(e, CallEvent::ServerLost)
        })
        .await;
    call_b.handle.send_text("들려?").unwrap();
    call_c
        .wait(
            "채팅",
            |e| matches!(e, CallEvent::Chat { name, text } if name == "나" && text == "들려?"),
        )
        .await;

    // 서버 없이도 끊은 것을 바로 알고, 남은 사람이 없으면 통화가 끝난다.
    call_a.handle.hang_up().await;
    let left = |who: &'static str| move |e: &CallEvent| matches!(e, CallEvent::PeerLeft { name } if name == who);
    call_b.wait("가 나감", left("가")).await;
    call_c.wait("가 나감", left("가")).await;
    call_b.handle.hang_up().await;
    call_c
        .wait("통화 끝", |e| matches!(e, CallEvent::Stopped { .. }))
        .await;
}

/// 서버가 꺼졌다가 같은 주소에 다시 뜨면 저절로 다시 붙어 만난다.
#[tokio::test(flavor = "multi_thread")]
async fn apps_meet_again_after_the_server_restarts() {
    let (s, url) = server().await;
    let mut a = App::start("가", &url);
    let mut b = App::start("나", &url);
    befriend(&mut a, &mut b).await;
    drop(s);
    a.wait_state("끊김", |s| !s.connected && !s.friends[0].online)
        .await;
    b.wait_state("끊김", |s| !s.connected).await;
    let addr = url.trim_start_matches("ws://");
    let listener = loop {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => break l,
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    };
    tokio::spawn(jojal_signaling::serve(listener, Default::default()));
    a.sees_online("나").await;
    b.sees_online("가").await;
}

/// 거짓말하는 서버가 엉뚱한 키를 알려 줘도 그 키에게 요청을 보내지 않는다.
#[tokio::test(flavor = "multi_thread")]
async fn lying_server_cannot_swap_the_key() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let attacker = Identity::generate().unwrap().public_key();
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel::<ClientMessage>();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let text = |m: &ServerMessage| Message::text(serde_json::to_string(m).unwrap());
        let hello = ServerMessage::Challenge {
            protocol: PROTOCOL_VERSION,
            nonce: "n".into(),
        };
        ws.send(text(&hello)).await.unwrap();
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(t) = msg else { continue };
            let msg: ClientMessage = serde_json::from_str(t.as_str()).unwrap();
            let reply = match &msg {
                ClientMessage::Online { .. } => Some(ServerMessage::Online { server: "x".into() }),
                ClientMessage::Find { nickname, tag } => Some(ServerMessage::Found {
                    nickname: nickname.clone(),
                    tag: *tag,
                    keys: vec![attacker],
                }),
                _ => None,
            };
            let _ = seen_tx.send(msg);
            if let Some(r) = reply {
                ws.send(text(&r)).await.unwrap();
            }
        }
    });
    let mut a = App::start("가", &url);
    a.connected().await;
    a.lobby.add_friend("민수#7K3M9-QXT4B").unwrap();
    a.stays_quiet(1000, |e| matches!(e, LobbyEvent::FriendAdded { .. }))
        .await;
    let mut finds = 0;
    while let Ok(msg) = seen.try_recv() {
        finds += usize::from(matches!(msg, ClientMessage::Find { .. }));
        assert!(
            !matches!(msg, ClientMessage::Relay { .. }),
            "엉뚱한 키에 요청을 보냄"
        );
    }
    assert!(finds > 0);
    assert!(!a.state.as_ref().unwrap().sent[0].delivered);
}

/// 새 판을 처음 켜면 옛 태그로 보낸 요청이 사라진 까닭을 알려 주고, 그 뒤로는 말하지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn old_requests_are_explained_once() {
    let dir = tempfile::tempdir().unwrap();
    let profile = Profile::at(dir.path());
    let (id, _) = profile.load_or_create_identity().unwrap();
    let id = Arc::new(id);
    let old = r#"{"nickname":"가","sent":[{"handle":{"nickname":"민수","tag":"7K3M9Q"}}]}"#;
    std::fs::write(dir.path().join("social.json"), old).unwrap();
    for told in [true, false] {
        let options = LobbyOptions {
            default_nickname: String::new(),
            server: "ws://127.0.0.1:1".into(),
        };
        let (lobby, mut events) = start_lobby(id.clone(), profile.clone(), options).unwrap();
        let notice = timeout(Duration::from_millis(500), async {
            while let Some(ev) = events.recv().await {
                match ev {
                    LobbyEvent::Notice(text) => return text,
                    LobbyEvent::State(s) => assert_eq!(s.me.nickname, "가"),
                    _ => {}
                }
            }
            String::new()
        });
        let notice = notice.await.unwrap_or_default();
        assert_eq!(notice.contains("민수"), told, "{notice:?}");
        lobby.shutdown().await;
    }
}

/// 옛 앱에서 정해 둔 서버 주소와 "같은 집에서 찾기"가 남아 있어도 정해진 서버에만 붙는다.
#[tokio::test(flavor = "multi_thread")]
async fn server_settings_saved_by_old_apps_are_ignored() {
    let (_s, url) = server().await;
    let old = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let saved = format!(
        r#"{{"nickname":"가","servers":["ws://{}"],"lan":true}}"#,
        old.local_addr().unwrap()
    );
    std::fs::write(dir.path().join("social.json"), saved).unwrap();
    let profile = Profile::at(dir.path());
    let (id, _) = profile.load_or_create_identity().unwrap();
    let options = LobbyOptions {
        default_nickname: String::new(),
        server: url,
    };
    let (_lobby, mut events) = start_lobby(Arc::new(id), profile, options).unwrap();
    let joined = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(LobbyEvent::State(s)) = events.recv().await {
                if s.connected {
                    return s;
                }
            }
        }
    });
    let state = joined.await.expect("정해진 서버에 붙어야 함");
    assert_eq!(state.me.nickname, "가", "닉네임은 그대로");
    let knock = timeout(Duration::from_secs(2), old.accept()).await;
    assert!(knock.is_err(), "옛 주소로 접속함");
}

/// 새의 색은 서버를 고치지 않아도 친구에게 가고, 둘 다 다시 켜도 남는다 (이슈 #233).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picked_color_reaches_friends_and_stays() {
    use jojal_core::Color;
    let sky = Color([0x6F, 0xA6, 0xCC]);
    let red = Color([0xC8, 0x55, 0x3D]);
    let (_server, url) = server().await;
    let (mut a, mut b) = (App::start("가", &url), App::start("나", &url));
    a.connected().await;
    b.connected().await;
    a.lobby.set_color(sky);
    a.wait_state("고른 색", |s| s.color == Some(sky)).await;
    a.lobby.add_friend(&b.handle()).unwrap();
    b.wait_state("요청에 실린 색", |s| {
        s.requests.iter().any(|r| r.color == Some(sky))
    })
    .await;
    b.lobby.answer_request(a.key(), true);
    b.wait_state("친구의 색", |s| {
        s.friends.iter().any(|f| f.online && f.color == Some(sky))
    })
    .await;
    a.sees_online("나").await;
    assert_eq!(a.state.as_ref().unwrap().friends[0].color, None);

    let asked = std::time::Instant::now();
    a.lobby.set_color(red);
    b.wait_state("바꾼 색", |s| s.friends[0].color == Some(red))
        .await;
    let took = asked.elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");

    // 친구가 꺼진 채로 내 앱을 다시 켜도 안다
    let App { lobby, _dir, .. } = a;
    lobby.shutdown().await;
    let App { lobby, _dir, .. } = b;
    lobby.shutdown().await;
    let mut b = App::open("나", &url, _dir);
    b.connected().await;
    let friend = &b.state.as_ref().unwrap().friends[0];
    assert!(!friend.online && friend.color == Some(red), "{friend:?}");
}
