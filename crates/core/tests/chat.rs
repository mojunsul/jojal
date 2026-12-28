//! 통화 밖의 대화: 앱 둘이 켜진 것처럼 로비 둘을 띄워, 실제 시그널링 서버와 WebRTC 연결로 확인한다.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jojal_core::chat::{ChatEvent, Message};
use jojal_core::lobby::{start_lobby, LobbyEvent, LobbyHandle, LobbyOptions, LobbyState};
use jojal_core::profile::Profile;
use jojal_core::{Identity, PublicKey};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message as Ws;

/// 켜져 있는 앱 하나.
struct App {
    key: PublicKey,
    lobby: Option<LobbyHandle>,
    events: UnboundedReceiver<LobbyEvent>,
    state: Option<LobbyState>,
    /// 지금까지 앱에 보인 말
    seen: Vec<Message>,
    delivered: u64,
    notices: Vec<String>,
    dir: tempfile::TempDir,
    server: String,
}

impl App {
    fn new(name: &str, server: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::at(dir.path());
        let (id, _) = profile.load_or_create_identity().unwrap();
        let mut social = profile.load_social();
        social.nickname = name.into();
        profile.save_social(&social).unwrap();
        Self {
            key: id.public_key(),
            lobby: None,
            events: tokio::sync::mpsc::unbounded_channel().1,
            state: None,
            seen: vec![],
            delivered: 0,
            notices: vec![],
            dir,
            server: server.into(),
        }
    }

    fn profile(&self) -> Profile {
        Profile::at(self.dir.path())
    }

    fn befriend(&self, other: &App, name: &str) {
        let mut friends = self.profile().load_friends().unwrap();
        friends.add(name, other.key).unwrap();
        self.profile().save_friends(&friends).unwrap();
    }

    async fn turn_on(&mut self) {
        let (id, _): (Identity, _) = self.profile().load_or_create_identity().unwrap();
        let options = LobbyOptions {
            default_nickname: "이름없음".into(),
            server: self.server.clone(),
        };
        let (lobby, events) = start_lobby(Arc::new(id), self.profile(), options).unwrap();
        self.lobby = Some(lobby);
        self.events = events;
        self.state = None;
        self.until("접속", |a| a.state.as_ref().is_some_and(|s| s.connected))
            .await;
    }

    async fn turn_off(&mut self) {
        self.lobby.take().unwrap().shutdown().await;
        // 대화 파일의 잠금이 풀릴 때까지
        while self.events.recv().await.is_some() {}
    }

    fn lobby(&self) -> &LobbyHandle {
        self.lobby.as_ref().unwrap()
    }

    async fn until(&mut self, what: &str, ok: impl Fn(&App) -> bool) {
        let done = timeout(Duration::from_secs(30), async {
            while !ok(self) {
                match self.events.recv().await.expect("로비가 끝남") {
                    LobbyEvent::State(s) => self.state = Some(*s),
                    LobbyEvent::Chat(ChatEvent::Message { message, .. }) => self.seen.push(message),
                    LobbyEvent::Chat(ChatEvent::Delivered { upto, .. }) => self.delivered = upto,
                    LobbyEvent::Notice(n) => self.notices.push(n),
                    _ => {}
                }
            }
        })
        .await;
        if done.is_err() {
            panic!(
                "{what} 기다리다 시간이 다 됨. 상태: {:#?}, 말: {:#?}, 알림: {:?}",
                self.state, self.seen, self.notices
            );
        }
    }

    async fn hears(&mut self, count: usize) {
        let heard = |a: &App| a.seen.iter().filter(|m| !m.mine).count();
        self.until(&format!("말 {count}개"), |a| heard(a) >= count)
            .await;
        assert_eq!(heard(self), count);
    }

    fn heard(&self) -> Vec<&str> {
        self.seen
            .iter()
            .filter(|m| !m.mine)
            .map(|m| m.text.as_str())
            .collect()
    }
}

async fn server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(jojal_signaling::serve(listener, Default::default()));
    url
}

/// 서버 앞에서 오가는 글을 모두 적어 두는 길목. 서버를 돌리는 사람이 볼 수 있는 것과 같다.
async fn tapped(server: String) -> (String, Arc<Mutex<String>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let tape = Arc::new(Mutex::new(String::new()));
    let record = tape.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (server, record) = (server.clone(), record.clone());
            tokio::spawn(async move {
                let app = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let (up, _) = tokio_tungstenite::connect_async(server).await.unwrap();
                let ((mut app_tx, mut app_rx), (mut up_tx, mut up_rx)) = (app.split(), up.split());
                let write = |m: &Ws| {
                    if let Ws::Text(t) = m {
                        record.lock().unwrap().push_str(t);
                    }
                };
                loop {
                    let sent = tokio::select! {
                        Some(Ok(m)) = app_rx.next() => { write(&m); up_tx.send(m).await }
                        Some(Ok(m)) = up_rx.next() => { write(&m); app_tx.send(m).await }
                        else => return,
                    };
                    if sent.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (url, tape)
}

/// 이 프로세스가 남긴 로그 전부.
fn log() -> &'static Mutex<String> {
    struct Tape(Mutex<String>);
    impl log::Log for Tape {
        fn enabled(&self, m: &log::Metadata) -> bool {
            !m.target().starts_with("libwebrtc") || m.level() <= log::Level::Info
        }
        fn log(&self, r: &log::Record) {
            if self.enabled(r.metadata()) {
                self.0.lock().unwrap().push_str(&format!("{}\n", r.args()));
            }
        }
        fn flush(&self) {}
    }
    static TAPE: OnceLock<Tape> = OnceLock::new();
    let tape = TAPE.get_or_init(|| Tape(Mutex::default()));
    let _ = log::set_logger(tape);
    log::set_max_level(log::LevelFilter::Trace);
    &tape.0
}

async fn friends(server: &str) -> (App, App) {
    let (a, b) = (App::new("가영", server), App::new("나래", server));
    a.befriend(&b, "나래");
    b.befriend(&a, "가영");
    (a, b)
}

#[tokio::test(flavor = "multi_thread")]
async fn friends_talk_without_a_call_and_the_server_sees_none_of_it() {
    let log = log();
    let (url, tape) = tapped(server().await).await;
    let (mut a, mut b) = friends(&url).await;
    a.turn_on().await;
    b.turn_on().await;
    a.until("친구가 켜짐", |a| {
        let s = a.state.as_ref().unwrap();
        s.friends[0].online && s.friends[0].chat
    })
    .await;
    a.lobby().send_chat(b.key, "비밀스러운 약속 하나");
    b.hears(1).await;
    assert_eq!(b.heard(), ["비밀스러운 약속 하나"]);
    a.until("전달됨", |a| a.delivered == 1).await;
    b.lobby().send_chat(a.key, "비밀스러운 답");
    a.hears(1).await;
    b.until("전달됨", |b| b.delivered == 1).await;

    let tape = tape.lock().unwrap();
    // 이어 달라는 소식과 연결 정보는 지나갔지만, 말은 어디에도 없다.
    assert!(tape.contains(r#"\"kind\":\"chat\""#));
    assert!(tape.contains("fingerprint"));
    assert!(!tape.contains("비밀"), "서버를 지나는 글에 대화가 있음");
    let log = log.lock().unwrap();
    assert!(!log.is_empty());
    assert!(!log.contains("비밀"), "로그에 대화가 있음");
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_written_while_the_friend_is_off_arrive_once_and_in_order() {
    let url = server().await;
    let (mut a, mut b) = friends(&url).await;
    a.turn_on().await;
    let texts: Vec<String> = (0..150).map(|i| format!("말 {i}")).collect();
    for t in &texts {
        a.lobby().send_chat(b.key, t);
    }
    a.until("다 씀", |a| a.seen.len() == texts.len()).await;
    // 둘이 켜진 때가 겹치지 않으면 닿지 않는다
    a.turn_off().await;
    b.turn_on().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(b.heard().is_empty());

    a.turn_on().await;
    // 받는 도중에 꺼졌다 켜져도 빠지거나 겹치지 않는다
    b.until("받기 시작", |b| b.seen.len() >= 10).await;
    b.turn_off().await;
    b.turn_on().await;
    a.until("모두 전달됨", |a| a.delivered == texts.len() as u64)
        .await;
    b.lobby().open_chat(a.key, 1000);
    let page = timeout(Duration::from_secs(10), async {
        loop {
            if let LobbyEvent::Chat(ChatEvent::Page { page, .. }) = b.events.recv().await.unwrap() {
                return page;
            }
        }
    })
    .await
    .unwrap();
    let got: Vec<&str> = page.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(got, texts);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_or_busy_history_does_not_stop_the_app() {
    let url = server().await;
    let (mut a, mut b) = friends(&url).await;
    // 대화 폴더가 있어야 할 자리에 파일이 있다
    std::fs::write(a.dir.path().join("chats"), "x").unwrap();
    a.turn_on().await;
    b.turn_on().await;
    b.until("친구가 켜짐", |b| {
        b.state.as_ref().unwrap().friends[0].online
    })
    .await;
    // 받을 수 없으면 받을 수 있다고 하지 않는다. 친구 쪽에서 기다린다.
    b.lobby().send_chat(a.key, "하나");
    b.until("씀", |b| b.seen.len() == 1).await;
    assert!(!b.state.as_ref().unwrap().friends[0].chat);
    a.lobby().send_chat(b.key, "둘");
    a.until("안내", |a| {
        a.notices.iter().any(|n| n.contains("대화를 열지 못했어요"))
    })
    .await;
}
