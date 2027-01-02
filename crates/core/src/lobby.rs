//! 통화 밖의 일: 닉네임#태그, 친구 요청, 접속 상태, 전화 걸고 받기.
//!
//! 앱이 켜져 있는 동안 [`Lobby`] 하나가 뒤에서 돌며 시그널링 서버의 로비에 붙어 있는다.
//! UI는 [`LobbyHandle`]로 일을 시키고 [`LobbyEvent`]를 받아 보여 주기만 한다. 서버 주소, 방 이름,
//! 공개키는 여기서 알아서 다루므로 사용자가 만질 일이 없다.
//!
//! **서버:** 모두가 정해진 서버 한 곳([`SERVER`])에만 붙는다. 끊기면 저절로 다시 붙는다.
//! 서버를 믿지는 않는다: 메시지는 모두 신원 키로 서명된다.
//!
//! **친구 요청:** 닉네임#태그로 키를 찾고, 받은 키에서 태그를 다시 계산해 맞을 때만 요청을 보낸다.
//! 상대가 받아들여야 서로 추가된다. 그 뒤로는 저장한 공개키만 믿는다.
//!
//! **전화:** 거는 쪽이 아무도 모르는 임의의 방을 만들고, 방 이름을 서명해 친구에게만 보낸다.
//! 받으면 그 방에 들어간다. 방에서도 서로 친구인 사람만 연결된다([`crate::call`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use futures_util::{SinkExt, StreamExt};
use jojal_protocol::handle::{clean_nickname, same_nickname};
use jojal_protocol::lobby::{LobbyBody, LobbyGuard, LobbySignal, RingAnswer};
use jojal_protocol::wire::{online_signing_bytes, ClientMessage, ServerMessage};
use jojal_protocol::{
    is_valid_room_name, Color, Envelope, Handle, Identity, PublicKey, Tag, MAX_ROOM_PEERS,
    PROTOCOL_VERSION,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

use crate::chat::talks::{self, Input, Output};
use crate::chat::ChatEvent;
use crate::profile::{Friends, Profile, SentRequest, Social};
use crate::signaling::{now_ms, open, random_hex, recv, Pacer, SEND_BURST, SEND_RATE};

/// 켜져 있다고 다시 알리는 간격.
const PRESENCE_EVERY: Duration = Duration::from_secs(20);
/// 새의 색을 바꾸고 친구들에게 알리기까지 기다리는 시간. 이보다 자주 보내지 않는다.
const COLOR_WAIT: Duration = Duration::from_millis(500);
/// 이만큼 소식이 없으면 꺼진 것으로 본다.
const PRESENCE_TIMEOUT: Duration = Duration::from_secs(50);
/// 보낸 친구 요청을 다시 시도하는 간격.
const REQUEST_EVERY: Duration = Duration::from_secs(10);
/// 한 번에 찾아볼 요청 수 (서버의 찾기 속도 제한보다 낮게).
const FINDS_PER_ROUND: usize = 3;
/// 전화를 다시 울리는 간격과, 안 받으면 그만두는 시간.
const RING_EVERY: Duration = Duration::from_secs(3);
const RING_TIMEOUT: Duration = Duration::from_secs(45);
/// 걸려 온 전화의 소식이 이만큼 없으면 끊긴 것으로 본다.
const INCOMING_TIMEOUT: Duration = Duration::from_secs(10);
/// 친구 한 명이 1분에 걸 수 있는 전화 수. 넘으면 울리지 않고 거절한다.
const RINGS_PER_MINUTE: usize = 5;
/// 쌓아 둘 최대 친구 요청 (모르는 사람이 보낼 수 있으므로 작게).
const MAX_REQUESTS: usize = 20;
const MAX_SENT: usize = 20;
const MAX_DECLINED: usize = 200;
const MAX_INTRODUCTIONS: usize = MAX_ROOM_PEERS;
/// 모르는 사람의 메시지를 받는 속도 (초당, 몰아서).
const STRANGER_RATE: f64 = 1.0;
const STRANGER_BURST: f64 = 10.0;
/// 서버가 이만큼 아무 말이 없으면 끊긴 것으로 본다 (서버는 20초마다 ping을 보낸다).
const SERVER_SILENCE: Duration = Duration::from_secs(50);

/// 앱이 접속하는 시그널링 서버. 앱 화면이나 실행 옵션으로는 바꿀 수 없다.
pub const SERVER: &str = "wss://jojal.mojunsul.com";

/// 로비를 시작할 때 정하는 것.
#[derive(Debug, Clone)]
pub struct LobbyOptions {
    /// 닉네임을 아직 정하지 않았을 때 임시로 쓸 이름
    pub default_nickname: String,
    /// 접속할 서버. 앱은 [`SERVER`], 시험은 이 컴퓨터에 켠 서버를 쓴다.
    pub server: String,
}

/// 친구 한 명의 상태.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendStatus {
    /// 내가 붙인 이름
    pub name: String,
    pub key: PublicKey,
    pub tag: Tag,
    /// 친구 앱이 켜져 있는지
    pub online: bool,
    /// 통화 밖에서 말을 주고받을 수 있는지. 친구가 켜져 있는데 `false`면 친구 앱이 옛 판이거나,
    /// 내 대화 기록을 열지 못했다.
    pub chat: bool,
    /// 친구가 고른 새의 색. 고르지 않았거나 옛 앱이면 `None`.
    pub color: Option<Color>,
}

/// 받은 친구 요청이나, 통화 중인 친구가 소개한 사람.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub key: PublicKey,
    pub handle: Handle,
    /// 소개한 친구 이름 (친구 요청이면 `None`)
    pub introduced_by: Option<String>,
    /// 그 사람이 고른 새의 색
    pub color: Option<Color>,
}

/// 보낸 친구 요청.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentStatus {
    pub handle: Handle,
    /// 상대를 찾아 요청을 보냈는지. `false`면 상대 앱이 켜지기를 기다리는 중.
    pub delivered: bool,
}

/// 화면에 보여 줄 로비 전체 상태. 바뀔 때마다 통째로 온다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LobbyState {
    pub me: Handle,
    /// 본인이 닉네임을 정했는지 (아니면 임시 이름)
    pub nickname_chosen: bool,
    /// 내가 고른 내 새의 색
    pub color: Option<Color>,
    pub friends: Vec<FriendStatus>,
    pub requests: Vec<Person>,
    pub introductions: Vec<Person>,
    pub sent: Vec<SentStatus>,
    /// 차단한 사람 이름
    pub blocked: Vec<String>,
    /// 서버에 붙어 있는지
    pub connected: bool,
}

/// 걸려 온 전화.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingCall {
    pub call: String,
    pub name: String,
    pub key: PublicKey,
    /// 거는 사람 말고 이미 통화 중인 사람 수
    pub others: u32,
    pub room: String,
}

/// 내가 건 전화의 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingResult {
    Accepted,
    Declined,
    Busy,
    NoAnswer,
    /// 친구 앱이 꺼져 있음
    Offline,
    /// 통화하던 방이 서버에서 사라져 부를 수 없음 ([`CallPlace::server_lost`])
    Unreachable,
}

/// 로비에서 일어나는 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LobbyEvent {
    State(Box<LobbyState>),
    /// 친구 요청이 새로 옴 (알림용. 목록은 [`LobbyState::requests`])
    Request(Person),
    /// 통화 중인 친구가 모르는 사람을 소개함 (알림용)
    Introduced(Person),
    /// 서로 친구가 됨
    FriendAdded {
        name: String,
        key: PublicKey,
    },
    /// 전화가 옴
    IncomingCall(IncomingCall),
    /// 전화가 받기 전에 끊김
    CallMissed {
        call: String,
        name: String,
    },
    /// 통화 중이라 받지 못한 전화
    MissedWhileBusy {
        name: String,
    },
    /// 서로 동시에 전화를 걸었음. 내 전화를 끊고 이 방으로 들어가면 된다.
    JoinInstead(IncomingCall),
    /// 내가 건 전화의 결과
    Ring {
        name: String,
        result: RingResult,
    },
    /// 친구와 따로 나누는 대화에 일어난 일
    Chat(ChatEvent),
    /// 사용자에게 보여 줄 안내
    Notice(String),
}

/// 지금 통화 중인 곳.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallPlace {
    pub room: String,
    /// 통화 중에 서버가 꺼졌는지. 서버가 다시 떠도 그 방은 없으므로 더는 부를 수 없다.
    pub server_lost: bool,
    /// 연결된 친구 이름
    pub members: Vec<String>,
}

#[derive(Debug)]
enum Command {
    SetNickname(String),
    SetColor(Color),
    AddFriend(Handle),
    CancelRequest(Handle),
    AnswerRequest(PublicKey, bool),
    AnswerIntroduction(PublicKey, bool),
    RemoveFriend(String),
    BlockKey(PublicKey),
    Unblock(String),
    Ring { name: String },
    AnswerCall { call: String, accept: bool },
    SetCall(Option<CallPlace>),
    Chat(Input),
    Shutdown,
}

/// 로비에 일을 시키는 손잡이. 복제해서 여러 곳에서 쓸 수 있다.
#[derive(Clone)]
pub struct LobbyHandle {
    commands: mpsc::UnboundedSender<Command>,
}

impl LobbyHandle {
    fn send(&self, c: Command) {
        let _ = self.commands.send(c);
    }

    /// 닉네임을 정한다. 태그는 바뀌지 않는다.
    pub fn set_nickname(&self, nickname: &str) -> Result<()> {
        self.send(Command::SetNickname(clean_nickname(nickname)?));
        Ok(())
    }

    /// 내 새의 색을 정한다. 켜져 있는 친구들에게 곧 알린다.
    pub fn set_color(&self, color: Color) {
        self.send(Command::SetColor(color));
    }

    /// `닉네임#태그`로 친구 요청을 보낸다. 상대 앱이 꺼져 있으면 켜질 때까지 기다렸다가 보낸다.
    pub fn add_friend(&self, handle: &str) -> Result<()> {
        self.send(Command::AddFriend(handle.parse()?));
        Ok(())
    }

    /// 보낸 친구 요청을 거둔다.
    pub fn cancel_request(&self, handle: &Handle) {
        self.send(Command::CancelRequest(handle.clone()));
    }

    /// 받은 친구 요청에 답한다.
    pub fn answer_request(&self, key: PublicKey, accept: bool) {
        self.send(Command::AnswerRequest(key, accept));
    }

    /// 소개받은 사람에게 친구 요청을 보내거나 무시한다.
    pub fn answer_introduction(&self, key: PublicKey, add: bool) {
        self.send(Command::AnswerIntroduction(key, add));
    }

    pub fn remove_friend(&self, name: &str) {
        self.send(Command::RemoveFriend(name.to_owned()));
    }

    /// 차단한다. 친구 목록에서 빼고, 요청과 전화도 받지 않는다.
    pub fn block(&self, key: PublicKey) {
        self.send(Command::BlockKey(key));
    }

    pub fn unblock(&self, name: &str) {
        self.send(Command::Unblock(name.to_owned()));
    }

    /// 지금 통화([`Self::set_call`])로 친구를 부른다.
    pub fn ring(&self, name: &str) {
        self.send(Command::Ring {
            name: name.to_owned(),
        });
    }

    /// 걸려 온 전화에 답한다. 받을 때는 부르는 쪽이 [`IncomingCall`]의 방으로 통화를 시작한다.
    pub fn answer_call(&self, call: &str, accept: bool) {
        self.send(Command::AnswerCall {
            call: call.to_owned(),
            accept,
        });
    }

    /// 지금 통화 중인 곳을 알려 준다. 통화가 끝나면 `None`: 울리던 전화도 거둔다.
    pub fn set_call(&self, place: Option<CallPlace>) {
        self.send(Command::SetCall(place));
    }

    /// 친구에게 말을 보낸다. 친구가 꺼져 있으면 내 컴퓨터에서 기다렸다가 둘 다 켜지면 간다.
    pub fn send_chat(&self, to: PublicKey, text: &str) {
        let text = text.to_owned();
        self.send(Command::Chat(Input::Say { to, text }));
    }

    /// 친구와의 가장 최근 말을 `limit`개까지 읽는다. [`ChatEvent::Page`]로 온다.
    pub fn open_chat(&self, friend: PublicKey, limit: usize) {
        self.send(Command::Chat(Input::Open { friend, limit }));
    }

    /// 더 오래된 말을 읽는다. `before`는 앞서 받은 [`crate::chat::Page::earlier`]다.
    pub fn older_chat(&self, friend: PublicKey, before: u64, limit: usize) {
        self.send(Command::Chat(Input::Older {
            friend,
            before,
            limit,
        }));
    }

    /// 친구가 한 말을 다 읽었다.
    pub fn read_chat(&self, friend: PublicKey) {
        self.send(Command::Chat(Input::Seen { friend }));
    }

    /// 친구와의 대화를 내 컴퓨터에서 지운다. 기다리던 말도 보내지 않는다.
    pub fn clear_chat(&self, friend: PublicKey) {
        self.send(Command::Chat(Input::Clear { friend }));
    }

    /// 친구들에게 꺼진다고 알리고 끝낸다.
    pub async fn shutdown(self) {
        self.send(Command::Shutdown);
        let _ = tokio::time::timeout(Duration::from_secs(1), self.commands.closed()).await;
    }
}

/// 새 통화에 쓸, 아무도 짐작할 수 없는 방 이름.
pub fn new_room() -> Result<String> {
    Ok(format!("call-{}", random_hex()?))
}

/// 로비를 시작한다. 반드시 tokio 런타임 안에서 부른다.
pub fn start_lobby(
    identity: Arc<Identity>,
    profile: Profile,
    options: LobbyOptions,
) -> Result<(LobbyHandle, mpsc::UnboundedReceiver<LobbyEvent>)> {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (conn_tx, conn_rx) = mpsc::unbounded_channel();
    let (chats, from_chats) = talks::start(
        identity.clone(),
        profile.clone(),
        options.server.clone(),
        ev_tx.clone(),
    );
    let lobby = Lobby::new(identity, profile, options, conn_tx, chats, ev_tx)?;
    tokio::spawn(lobby.run(cmd_rx, conn_rx, from_chats));
    Ok((LobbyHandle { commands: cmd_tx }, ev_rx))
}

/// 서버 접속.
struct Conn {
    /// 붙을 때마다 새로 정하는 번호. 이미 버린 접속에서 늦게 온 소식을 가려낸다.
    id: u64,
    /// 로비에 들어갔는지
    up: bool,
    out: mpsc::UnboundedSender<ClientMessage>,
    task: JoinHandle<()>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.task.abort();
    }
}

enum ConnEvent {
    Up,
    Relay { from: PublicKey, envelope: Envelope },
    Found { tag: Tag, keys: Vec<PublicKey> },
    Down { reason: String },
}

/// 내가 걸고 있는 전화.
struct Ringing {
    call: String,
    key: PublicKey,
    started: Instant,
    next: Instant,
}

/// 걸려 온 전화.
struct Incoming {
    info: IncomingCall,
    heard: Instant,
}

struct Lobby {
    identity: Arc<Identity>,
    me: PublicKey,
    my_tag: Tag,
    profile: Profile,
    social: Social,
    friends: Friends,
    options: LobbyOptions,
    /// 친구 태그 (계산이 느려서 기억해 둔다)
    tags: HashMap<PublicKey, Tag>,
    conn: Option<Conn>,
    next_conn: u64,
    /// 서버에 다시 붙을 시각과 연달아 실패한 횟수
    retry_at: Instant,
    fails: u32,
    conn_tx: mpsc::UnboundedSender<(u64, ConnEvent)>,
    session: String,
    seq: u64,
    guard: LobbyGuard,
    strangers: Pacer,
    /// 친구 소식을 마지막으로 들은 시각
    seen: HashMap<PublicKey, Instant>,
    /// 친구가 스스로 알린 닉네임
    nicknames: HashMap<PublicKey, String>,
    requests: Vec<Person>,
    introductions: Vec<Person>,
    /// 이번 통화에서 무시하기로 한 소개
    dismissed: HashSet<PublicKey>,
    ringing: Vec<Ringing>,
    incoming: Vec<Incoming>,
    /// 이미 답한 전화 (같은 전화가 다시 울리면 같은 답을 보낸다)
    answered: VecDeque<(String, RingAnswer)>,
    ring_log: HashMap<PublicKey, VecDeque<Instant>>,
    place: Option<CallPlace>,
    /// 이번 통화에서 이미 소개한 짝 (받는 사람, 소개한 사람)
    introduced: HashSet<(PublicKey, PublicKey)>,
    find_turn: usize,
    next_presence: Instant,
    next_requests: Instant,
    last_state: Option<LobbyState>,
    /// 통화 밖의 대화를 맡는 일꾼
    chats: mpsc::UnboundedSender<Input>,
    /// 대화 기록을 열어서 말을 받을 수 있는지
    chat_ready: bool,
    /// 이 기능을 아는 앱을 쓰는 친구
    chatters: HashSet<PublicKey>,
    /// 일꾼에게 마지막으로 알려 준 친구 목록
    told_chats: Vec<(PublicKey, bool)>,
    events: mpsc::UnboundedSender<LobbyEvent>,
}

impl Lobby {
    fn new(
        identity: Arc<Identity>,
        profile: Profile,
        options: LobbyOptions,
        conn_tx: mpsc::UnboundedSender<(u64, ConnEvent)>,
        chats: mpsc::UnboundedSender<Input>,
        events: mpsc::UnboundedSender<LobbyEvent>,
    ) -> Result<Self> {
        let me = identity.public_key();
        let friends = profile.load_friends()?;
        Ok(Self {
            me,
            my_tag: Tag::of(&me),
            identity,
            social: profile.load_social(),
            friends,
            profile,
            options,
            tags: HashMap::new(),
            conn: None,
            next_conn: 0,
            retry_at: Instant::now(),
            fails: 0,
            conn_tx,
            session: random_hex()?,
            seq: 0,
            guard: LobbyGuard::default(),
            strangers: Pacer::new(STRANGER_RATE, STRANGER_BURST),
            seen: HashMap::new(),
            nicknames: HashMap::new(),
            requests: vec![],
            introductions: vec![],
            dismissed: HashSet::new(),
            ringing: vec![],
            incoming: vec![],
            answered: VecDeque::new(),
            ring_log: HashMap::new(),
            place: None,
            introduced: HashSet::new(),
            find_turn: 0,
            next_presence: Instant::now(),
            next_requests: Instant::now(),
            last_state: None,
            chats,
            chat_ready: false,
            chatters: HashSet::new(),
            told_chats: vec![],
            events,
        })
    }

    async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        mut conn_events: mpsc::UnboundedReceiver<(u64, ConnEvent)>,
        mut from_chats: mpsc::UnboundedReceiver<Output>,
    ) {
        self.explain_outdated_requests();
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            self.publish_state();
            tokio::select! {
                cmd = commands.recv() => match cmd {
                    Some(Command::Shutdown) | None => break,
                    Some(cmd) => self.on_command(cmd),
                },
                Some((id, ev)) = conn_events.recv() => self.on_conn_event(id, ev),
                Some(o) = from_chats.recv() => self.on_chats(o),
                _ = tick.tick() => self.on_tick(Instant::now()),
            }
        }
        // 켜져 있는 친구들에게 꺼진다고 알린다.
        self.stop_ringing(|_| true);
        for key in self.online_friends() {
            self.send_presence(key, false, false);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    fn emit(&self, ev: LobbyEvent) {
        let _ = self.events.send(ev);
    }

    fn notice(&self, text: impl Into<String>) {
        self.emit(LobbyEvent::Notice(text.into()));
    }

    fn nickname(&self) -> String {
        [&self.social.nickname, &self.options.default_nickname]
            .into_iter()
            .find_map(|n| clean_nickname(n).ok())
            .unwrap_or_else(|| "조잘".to_owned())
    }

    fn tag(&mut self, key: PublicKey) -> Tag {
        *self.tags.entry(key).or_insert_with(|| Tag::of(&key))
    }

    /// 상태가 바뀌었으면 통째로 알린다.
    fn publish_state(&mut self) {
        let friends = self.friends.friends.clone();
        let state = LobbyState {
            me: Handle {
                nickname: self.nickname(),
                tag: self.my_tag,
            },
            nickname_chosen: clean_nickname(&self.social.nickname).is_ok(),
            color: self.social.color,
            friends: friends
                .into_iter()
                .map(|f| FriendStatus {
                    tag: self.tag(f.key),
                    online: self.is_online(&f.key),
                    chat: self.chat_ready && self.chatters.contains(&f.key),
                    color: f.color,
                    name: f.name,
                    key: f.key,
                })
                .collect(),
            requests: self.requests.clone(),
            introductions: self.introductions.clone(),
            sent: self
                .social
                .sent
                .iter()
                .map(|s| SentStatus {
                    handle: s.handle.clone(),
                    delivered: s.key.is_some(),
                })
                .collect(),
            blocked: self
                .friends
                .blocked
                .iter()
                .map(|b| b.name.clone())
                .collect(),
            connected: self.is_up(),
        };
        let chats: Vec<(PublicKey, bool)> = state
            .friends
            .iter()
            .filter(|f| !self.friends.is_blocked(&f.key))
            .map(|f| (f.key, f.online && f.chat))
            .collect();
        if self.told_chats != chats {
            self.told_chats.clone_from(&chats);
            let _ = self.chats.send(Input::Friends(chats));
        }
        if self.last_state.as_ref() != Some(&state) {
            self.last_state = Some(state.clone());
            self.emit(LobbyEvent::State(Box::new(state)));
        }
    }

    // ── 통화 밖의 대화 ──

    fn on_chats(&mut self, o: Output) {
        match o {
            Output::Ready => {
                self.chat_ready = true;
                for key in self.friend_keys() {
                    self.send_presence(key, true, false);
                }
                self.publish_state();
            }
            Output::Knock { to, room } => self.send(to, LobbyBody::Chat { room }),
        }
    }

    // ── 저장 ──

    fn save_social(&self) {
        if let Err(e) = self.profile.save_social(&self.social) {
            self.notice(format!("설정을 저장하지 못했어요: {e:#}"));
        }
    }

    /// 태그가 길어지면서 버린 요청이 있으면 한 번 알리고, 다시 알리지 않게 저장한다.
    fn explain_outdated_requests(&self) {
        let (_, names) = self.profile.load_social_and_outdated();
        if names.is_empty() {
            return;
        }
        self.save_social();
        self.notice(format!(
            "태그가 10자로 길어졌어요. 아직 찾지 못한 친구 요청({})은 지웠으니, 새 닉네임#태그를 받아 다시 보내 주세요",
            names.join(", ")
        ));
    }

    /// 친구 목록을 고치고 저장한다. 다른 곳(CLI)에서 바꿨을 수 있어 먼저 다시 읽는다.
    fn edit_friends<T>(&mut self, f: impl FnOnce(&mut Friends) -> Result<T>) -> Result<T> {
        let mut friends = self.profile.load_friends()?;
        let out = f(&mut friends)?;
        self.profile.save_friends(&friends)?;
        self.friends = friends;
        Ok(out)
    }

    // ── 서버 접속 ──

    fn connect(&mut self) {
        let id = self.next_conn;
        self.next_conn += 1;
        let (out, out_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_conn(
            id,
            self.options.server.clone(),
            self.identity.clone(),
            self.nickname(),
            out_rx,
            self.conn_tx.clone(),
        ));
        self.conn = Some(Conn {
            id,
            up: false,
            out,
            task,
        });
    }

    fn drop_conn(&mut self) {
        self.conn = None;
        self.seen.clear();
    }

    fn is_up(&self) -> bool {
        self.conn.as_ref().is_some_and(|c| c.up)
    }

    fn on_conn_event(&mut self, id: u64, ev: ConnEvent) {
        let Some(conn) = self.conn.as_mut().filter(|c| c.id == id) else {
            return;
        };
        match ev {
            ConnEvent::Up => {
                log::info!("로비에 붙음: {}", self.options.server);
                conn.up = true;
                self.fails = 0;
                for key in self.friend_keys() {
                    self.send_presence(key, true, true);
                }
                self.next_requests = Instant::now();
            }
            ConnEvent::Down { reason } => {
                log::info!("로비 접속 끊김 ({}): {reason}", self.options.server);
                let wait = Duration::from_secs((2u64 << self.fails.min(4)).min(30));
                self.retry_at = Instant::now() + wait;
                self.fails += 1;
                self.drop_conn();
            }
            ConnEvent::Relay { from, envelope } => self.on_relay(from, &envelope),
            ConnEvent::Found { tag, keys } => self.on_found(tag, keys),
        }
    }

    // ── 보내기 ──

    /// 서명해서 보낸다. 서버에 붙어 있지 않으면 버린다.
    fn send(&mut self, to: PublicKey, body: LobbyBody) {
        self.seq += 1;
        let envelope = LobbySignal {
            from: self.me,
            to,
            session: self.session.clone(),
            seq: self.seq,
            sent_at_ms: now_ms(),
            body,
        }
        .seal(&self.identity);
        self.tell_server(ClientMessage::Relay { to, envelope });
    }

    fn tell_server(&self, msg: ClientMessage) {
        if let Some(c) = self.conn.as_ref().filter(|c| c.up) {
            let _ = c.out.send(msg);
        }
    }

    fn send_presence(&mut self, to: PublicKey, online: bool, reply: bool) {
        let nickname = self.nickname();
        self.send(
            to,
            LobbyBody::Presence {
                nickname,
                online,
                reply,
                chat: self.chat_ready,
                color: self.social.color,
            },
        );
    }

    /// 친구가 알려 준 색을 적는다. 바뀌었을 때만 저장한다.
    fn learn_color(&mut self, from: PublicKey, color: Option<Color>) {
        if self.friends.get(&from).is_none_or(|f| f.color == color) {
            return;
        }
        let saved = self.edit_friends(|f| {
            f.set_color(&from, color);
            Ok(())
        });
        if let Err(e) = saved {
            log::warn!("친구의 색을 저장하지 못함: {e:#}");
        }
    }

    fn friend_keys(&self) -> Vec<PublicKey> {
        self.friends.friends.iter().map(|f| f.key).collect()
    }

    fn is_online(&self, key: &PublicKey) -> bool {
        self.seen
            .get(key)
            .is_some_and(|at| at.elapsed() < PRESENCE_TIMEOUT)
    }

    fn online_friends(&self) -> Vec<PublicKey> {
        self.friend_keys()
            .into_iter()
            .filter(|k| self.is_online(k))
            .collect()
    }

    // ── 시간이 지나면 하는 일 ──

    fn on_tick(&mut self, now: Instant) {
        if self.conn.is_none() && now >= self.retry_at {
            self.connect();
        }
        if now >= self.next_presence {
            self.next_presence = now + PRESENCE_EVERY;
            // 터미널(`jojal`)에서 차단하거나 키를 폐기했을 수 있으므로 친구 목록을 다시 읽는다.
            if let Ok(friends) = self.profile.load_friends() {
                self.friends = friends;
            }
            for key in self.friend_keys() {
                // 아직 모르는 친구에게는 답을 달라고 한다.
                let reply = !self.is_online(&key);
                self.send_presence(key, true, reply);
            }
        }
        if now >= self.next_requests && self.is_up() {
            self.next_requests = now + REQUEST_EVERY;
            self.push_requests();
        }
        self.keep_ringing(now);
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.incoming)
            .into_iter()
            .partition(|i| now.duration_since(i.heard) > INCOMING_TIMEOUT);
        self.incoming = kept;
        for i in gone {
            self.emit(LobbyEvent::CallMissed {
                call: i.info.call,
                name: i.info.name,
            });
        }
    }

    // ── 친구 요청 ──

    /// 보낸 요청을 다시 시도한다: 키를 모르면 찾고, 알면 요청을 보낸다.
    fn push_requests(&mut self) {
        let nickname = self.nickname();
        let known: Vec<PublicKey> = self.social.sent.iter().filter_map(|s| s.key).collect();
        for key in known {
            self.send(
                key,
                LobbyBody::FriendRequest {
                    nickname: nickname.clone(),
                    color: self.social.color,
                },
            );
        }
        let unknown: Vec<Handle> = self
            .social
            .sent
            .iter()
            .filter(|s| s.key.is_none())
            .map(|s| s.handle.clone())
            .collect();
        for i in 0..unknown.len().min(FINDS_PER_ROUND) {
            let h = &unknown[(self.find_turn + i) % unknown.len()];
            self.tell_server(ClientMessage::Find {
                nickname: h.nickname.clone(),
                tag: h.tag,
            });
        }
        self.find_turn = self.find_turn.wrapping_add(FINDS_PER_ROUND);
    }

    fn on_found(&mut self, tag: Tag, keys: Vec<PublicKey>) {
        let Some(pos) = self
            .social
            .sent
            .iter()
            .position(|s| s.key.is_none() && s.handle.tag == tag)
        else {
            return;
        };
        // 서버 말을 믿지 않고 키에서 태그를 다시 계산한다.
        let mut valid: Vec<PublicKey> = keys
            .into_iter()
            .take(8)
            .filter(|k| *k != self.me && Tag::of(k) == tag)
            .collect();
        valid.dedup();
        let handle = self.social.sent[pos].handle.clone();
        match valid.as_slice() {
            [] => {}
            [key] => {
                let key = *key;
                if self.friends.contains(&key) || self.friends.is_blocked(&key) {
                    self.social.sent.remove(pos);
                    self.save_social();
                    let name = self.friends.display_name(&key);
                    self.notice(if self.friends.is_blocked(&key) {
                        format!("{handle} 님은 차단한 사람이에요. 차단을 먼저 풀어 주세요")
                    } else {
                        format!("{handle} 님은 이미 친구예요 ({name})")
                    });
                    return;
                }
                self.social.sent[pos].key = Some(key);
                self.save_social();
                self.push_requests();
            }
            _ => {
                // 우연히 겹칠 일은 사실상 없으므로, 누군가 일부러 만든 키일 수 있다.
                self.social.sent.remove(pos);
                self.save_social();
                self.notice(format!(
                    "{handle} 을(를) 쓰는 사람이 둘 이상이라 추가하지 않았어요. 누군가 흉내 내고 있을 수 있어요"
                ));
            }
        }
    }

    /// 서로 받아들였으므로 친구로 넣는다.
    fn become_friends(&mut self, key: PublicKey, handle: &Handle) {
        self.requests.retain(|r| r.key != key);
        self.introductions.retain(|r| r.key != key);
        self.social
            .sent
            .retain(|s| s.key != Some(key) && s.handle.tag != handle.tag);
        self.social.declined.retain(|k| *k != key);
        self.save_social();
        if self.friends.contains(&key) {
            return;
        }
        match self.edit_friends(|f| f.add_handle(handle, key)) {
            Ok(name) => {
                self.emit(LobbyEvent::FriendAdded { name, key });
                self.send_presence(key, true, true);
            }
            Err(e) => self.notice(format!("친구를 추가하지 못했어요: {e:#}")),
        }
    }

    fn accept_request(&mut self, key: PublicKey, handle: &Handle) {
        self.become_friends(key, handle);
        let nickname = self.nickname();
        self.send(key, LobbyBody::FriendAccept { nickname });
    }

    fn on_friend_request(&mut self, from: PublicKey, nickname: &str, color: Option<Color>) {
        if self.friends.contains(&from) {
            // 상대가 내 답을 못 받았거나 나를 지웠다가 다시 추가하는 중.
            let nickname = self.nickname();
            self.send(from, LobbyBody::FriendAccept { nickname });
            return;
        }
        if let Some(r) = self.requests.iter_mut().find(|r| r.key == from) {
            r.color = color;
            return;
        }
        if self.social.declined.contains(&from) {
            return;
        }
        let Ok(handle) = Handle::of(&from, nickname) else {
            return;
        };
        if self
            .social
            .sent
            .iter()
            .any(|s| s.key == Some(from) || (s.key.is_none() && s.handle == handle))
        {
            // 나도 요청해 둔 사람이면 바로 친구가 된다.
            self.accept_request(from, &handle);
            return;
        }
        if self.requests.len() >= MAX_REQUESTS {
            log::warn!("친구 요청이 너무 많이 쌓여 버림");
            return;
        }
        // 소개받은 사람이 먼저 요청했으면 요청 하나만 보여 준다.
        self.introductions.retain(|p| p.key != from);
        let person = Person {
            key: from,
            handle,
            introduced_by: None,
            color,
        };
        self.requests.push(person.clone());
        self.emit(LobbyEvent::Request(person));
    }

    // ── 받은 메시지 ──

    fn on_relay(&mut self, from: PublicKey, envelope: &Envelope) {
        if from == self.me || self.friends.is_blocked(&from) {
            return;
        }
        let is_friend = self.friends.contains(&from);
        if !is_friend {
            let now = Instant::now();
            if !self.strangers.wait(now).is_zero() {
                log::warn!("모르는 사람의 메시지가 너무 잦아 버림");
                return;
            }
            self.strangers.take(now);
        }
        let signal = match LobbySignal::open(envelope, &from, &self.me, now_ms()) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("{} 의 로비 메시지를 버림: {e}", from.short());
                return;
            }
        };
        if is_friend {
            self.seen.insert(from, Instant::now());
        }
        if !self.guard.is_new(&signal) {
            return;
        }
        match signal.body {
            LobbyBody::FriendRequest { nickname, color } => {
                self.on_friend_request(from, &nickname, color)
            }
            LobbyBody::FriendAccept { nickname } if !is_friend => {
                // 내가 요청한 키가 보낸 답만 받는다.
                let sent = self.social.sent.iter().find(|s| s.key == Some(from));
                if let Some(handle) = sent.map(|s| s.handle.clone()) {
                    let handle = Handle::of(&from, &nickname).unwrap_or(handle);
                    self.become_friends(from, &handle);
                }
            }
            _ if !is_friend => log::debug!("친구가 아닌 {} 의 메시지를 무시함", from.short()),
            LobbyBody::FriendAccept { .. } => {}
            LobbyBody::Presence {
                nickname,
                online,
                reply,
                chat,
                color,
            } => {
                self.learn_color(from, color);
                if chat {
                    self.chatters.insert(from);
                } else {
                    self.chatters.remove(&from);
                }
                if let Ok(n) = clean_nickname(&nickname) {
                    self.nicknames.insert(from, n);
                }
                if !online {
                    self.seen.remove(&from);
                } else if reply {
                    self.send_presence(from, true, false);
                }
            }
            LobbyBody::Ring {
                call, room, others, ..
            } => self.on_ring(from, call, room, others),
            LobbyBody::RingCancel { call } => {
                if let Some(i) = self
                    .incoming
                    .iter()
                    .position(|i| i.info.call == call && i.info.key == from)
                {
                    let i = self.incoming.remove(i);
                    self.emit(LobbyEvent::CallMissed {
                        call,
                        name: i.info.name,
                    });
                }
            }
            LobbyBody::RingReply { call, answer } => {
                if let Some(i) = self
                    .ringing
                    .iter()
                    .position(|r| r.call == call && r.key == from)
                {
                    self.ringing.remove(i);
                    self.emit(LobbyEvent::Ring {
                        name: self.friends.display_name(&from),
                        result: match answer {
                            RingAnswer::Accepted => RingResult::Accepted,
                            RingAnswer::Declined => RingResult::Declined,
                            RingAnswer::Busy => RingResult::Busy,
                        },
                    });
                }
            }
            LobbyBody::Introduce {
                key,
                nickname,
                color,
            } => self.on_introduce(from, key, &nickname, color),
            LobbyBody::Chat { room } => {
                let _ = self.chats.send(Input::Knock { from, room });
            }
        }
    }

    // ── 전화 ──

    fn on_ring(&mut self, from: PublicKey, call: String, room: String, others: u32) {
        if call.len() > 64 || !is_valid_room_name(&room) {
            return;
        }
        if let Some((_, answer)) = self.answered.iter().find(|(c, _)| *c == call) {
            // 답이 사라졌을 수 있으니 같은 답을 다시 보낸다.
            let answer = *answer;
            self.send(from, LobbyBody::RingReply { call, answer });
            return;
        }
        if let Some(i) = self.incoming.iter_mut().find(|i| i.info.call == call) {
            i.heard = Instant::now();
            return;
        }
        let info = IncomingCall {
            call: call.clone(),
            name: self.friends.display_name(&from),
            key: from,
            others: others.min(MAX_ROOM_PEERS as u32),
            room,
        };
        if let Some(place) = &self.place {
            if place.room == info.room {
                self.reply_ring(from, call, RingAnswer::Accepted);
            } else if place.members.is_empty() && self.ringing.iter().any(|r| r.key == from) {
                // 서로 동시에 전화를 걸었다. 키가 작은 쪽의 방으로 모인다.
                if self.me > from {
                    self.reply_ring(from, call, RingAnswer::Accepted);
                    self.emit(LobbyEvent::JoinInstead(info));
                }
            } else {
                self.reply_ring(from, call, RingAnswer::Busy);
                if !self.rings_too_often(from) {
                    self.emit(LobbyEvent::MissedWhileBusy { name: info.name });
                }
            }
            return;
        }
        if self.rings_too_often(from) {
            self.reply_ring(from, call, RingAnswer::Declined);
            return;
        }
        self.incoming.push(Incoming {
            info: info.clone(),
            heard: Instant::now(),
        });
        self.emit(LobbyEvent::IncomingCall(info));
    }

    /// 이 친구가 새 전화를 너무 자주 거는지. 아니면 이번 전화를 세어 둔다.
    fn rings_too_often(&mut self, from: PublicKey) -> bool {
        let now = Instant::now();
        let log = self.ring_log.entry(from).or_default();
        log.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
        if log.len() >= RINGS_PER_MINUTE {
            return true;
        }
        log.push_back(now);
        false
    }

    fn reply_ring(&mut self, to: PublicKey, call: String, answer: RingAnswer) {
        if self.answered.len() >= 32 {
            self.answered.pop_front();
        }
        self.answered.push_back((call.clone(), answer));
        self.send(to, LobbyBody::RingReply { call, answer });
    }

    fn ring(&mut self, name: &str) {
        let Some(key) = self.key_of(name) else {
            return;
        };
        let result = |result| LobbyEvent::Ring {
            name: name.to_owned(),
            result,
        };
        let Some(place) = &self.place else {
            return;
        };
        if self.ringing.iter().any(|r| r.key == key) || place.members.iter().any(|m| m == name) {
            return;
        }
        if !self.is_online(&key) {
            return self.emit(result(RingResult::Offline));
        }
        if place.members.is_empty() {
            // 통화를 준비하는 사이에 그 친구의 전화가 먼저 와 있었으면 한 방으로 모인다.
            if let Some(pos) = self.incoming.iter().position(|i| i.info.key == key) {
                let i = self.incoming.remove(pos);
                if self.me > key {
                    self.reply_ring(key, i.info.call.clone(), RingAnswer::Accepted);
                    return self.emit(LobbyEvent::JoinInstead(i.info));
                }
                // 키가 작은 쪽이면 그대로 건다. 상대가 이 방으로 온다.
            }
        }
        if place.server_lost {
            return self.emit(result(RingResult::Unreachable));
        }
        let Ok(call) = random_hex() else { return };
        let now = Instant::now();
        self.ringing.push(Ringing {
            call,
            key,
            started: now,
            next: now,
        });
        self.keep_ringing(now);
    }

    /// 울리는 전화를 다시 보내고, 너무 오래 울리면 그만둔다.
    fn keep_ringing(&mut self, now: Instant) {
        let Some(place) = self.place.clone() else {
            return;
        };
        let (expired, mut kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.ringing)
            .into_iter()
            .partition(|r| now.duration_since(r.started) > RING_TIMEOUT);
        let nickname = self.nickname();
        for r in kept.iter_mut().filter(|r| now >= r.next) {
            r.next = now + RING_EVERY;
            self.send(
                r.key,
                LobbyBody::Ring {
                    call: r.call.clone(),
                    room: place.room.clone(),
                    nickname: nickname.clone(),
                    others: place.members.len() as u32,
                },
            );
        }
        self.ringing = kept;
        for r in expired {
            self.send(r.key, LobbyBody::RingCancel { call: r.call });
            self.emit(LobbyEvent::Ring {
                name: self.friends.display_name(&r.key),
                result: RingResult::NoAnswer,
            });
        }
    }

    /// 고른 전화를 거둔다.
    fn stop_ringing(&mut self, which: impl Fn(&Ringing) -> bool) {
        let (stopped, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.ringing)
            .into_iter()
            .partition(which);
        self.ringing = kept;
        for r in stopped {
            self.send(r.key, LobbyBody::RingCancel { call: r.call });
        }
    }

    fn set_call(&mut self, place: Option<CallPlace>) {
        let same_room = matches!((&self.place, &place), (Some(a), Some(b)) if a.room == b.room);
        if !same_room {
            self.stop_ringing(|_| true);
            self.introduced.clear();
            self.introductions.clear();
            self.dismissed.clear();
        }
        self.place = place;
        let Some(place) = self.place.clone() else {
            return;
        };
        // 연결된 친구들을 서로에게 소개한다. 이미 친구 사이면 받는 쪽이 그냥 버린다.
        let members: Vec<PublicKey> = self
            .friends
            .friends
            .iter()
            .filter(|f| place.members.contains(&f.name))
            .map(|f| f.key)
            .collect();
        for to in &members {
            for key in &members {
                if to != key && self.introduced.insert((*to, *key)) {
                    let Some(nickname) = self.friend_nickname(key) else {
                        continue;
                    };
                    self.send(
                        *to,
                        LobbyBody::Introduce {
                            key: *key,
                            nickname,
                            color: self.friends.get(key).and_then(|f| f.color),
                        },
                    );
                }
            }
        }
    }

    /// 친구가 스스로 쓰는 닉네임. 아직 못 들었으면 내가 붙인 이름에서 태그를 뗀 것.
    fn friend_nickname(&self, key: &PublicKey) -> Option<String> {
        self.nicknames.get(key).cloned().or_else(|| {
            let name = &self.friends.get(key)?.name;
            clean_nickname(name.split('#').next().unwrap_or(name)).ok()
        })
    }

    fn on_introduce(
        &mut self,
        by: PublicKey,
        key: PublicKey,
        nickname: &str,
        color: Option<Color>,
    ) {
        let skip = self.place.is_none()
            || key == self.me
            || self.friends.contains(&key)
            || self.friends.is_blocked(&key)
            || self.dismissed.contains(&key)
            || self.introductions.iter().any(|p| p.key == key)
            || self.introductions.len() >= MAX_INTRODUCTIONS;
        if skip {
            return;
        }
        let Ok(handle) = Handle::of(&key, nickname) else {
            return;
        };
        let person = Person {
            key,
            handle,
            introduced_by: Some(self.friends.display_name(&by)),
            color,
        };
        self.introductions.push(person.clone());
        self.emit(LobbyEvent::Introduced(person));
    }

    // ── UI가 시킨 일 ──

    fn on_command(&mut self, cmd: Command) {
        match cmd {
            Command::Shutdown => unreachable!("run()에서 처리함"),
            Command::SetNickname(n) => {
                if self.social.nickname == n {
                    return;
                }
                self.social.nickname = n;
                self.save_social();
                // 서버는 접속할 때 들은 닉네임으로 찾아 주므로 다시 붙는다.
                self.drop_conn();
                self.connect();
            }
            Command::SetColor(color) => {
                if self.social.color == Some(color) {
                    return;
                }
                self.social.color = Some(color);
                self.save_social();
                // 색을 이것저것 눌러 볼 때 모두 보내지 않게, 정해진 소식을 앞당기기만 한다.
                let soon = Instant::now() + COLOR_WAIT;
                self.next_presence = self.next_presence.min(soon);
            }
            Command::AddFriend(handle) => self.add_friend(handle),
            Command::CancelRequest(handle) => {
                self.social.sent.retain(|s| s.handle != handle);
                self.save_social();
            }
            Command::AnswerRequest(key, accept) => {
                let Some(pos) = self.requests.iter().position(|r| r.key == key) else {
                    return;
                };
                let person = self.requests.remove(pos);
                if accept {
                    self.accept_request(key, &person.handle);
                    self.learn_color(key, person.color);
                } else {
                    self.decline(key);
                }
            }
            Command::AnswerIntroduction(key, add) => {
                let Some(pos) = self.introductions.iter().position(|r| r.key == key) else {
                    return;
                };
                let person = self.introductions.remove(pos);
                if !add {
                    self.dismissed.insert(key);
                } else if self.requests.iter().any(|r| r.key == key) {
                    self.accept_request(key, &person.handle);
                } else if self.social.sent.len() < MAX_SENT {
                    self.social.declined.retain(|k| *k != key);
                    self.social.sent.push(SentRequest {
                        handle: person.handle,
                        key: Some(key),
                    });
                    self.save_social();
                    self.push_requests();
                }
            }
            Command::RemoveFriend(name) => {
                if let Some(key) = self.key_of(&name) {
                    self.stop_ringing(|r| r.key == key);
                }
                if let Err(e) = self.edit_friends(|f| Ok(f.remove(&name))) {
                    self.notice(format!("친구를 지우지 못했어요: {e:#}"));
                }
            }
            Command::BlockKey(key) => self.block(key),
            Command::Unblock(name) => {
                if let Err(e) = self.edit_friends(|f| Ok(f.unblock(&name))) {
                    self.notice(format!("차단을 풀지 못했어요: {e:#}"));
                }
            }
            Command::Ring { name } => self.ring(&name),
            Command::AnswerCall { call, accept } => {
                let Some(pos) = self.incoming.iter().position(|i| i.info.call == call) else {
                    return;
                };
                let i = self.incoming.remove(pos);
                let answer = if accept {
                    RingAnswer::Accepted
                } else {
                    RingAnswer::Declined
                };
                self.reply_ring(i.info.key, call, answer);
            }
            Command::SetCall(place) => self.set_call(place),
            Command::Chat(input) => {
                let _ = self.chats.send(input);
            }
        }
    }

    fn add_friend(&mut self, handle: Handle) {
        if handle.tag == self.my_tag {
            return self.notice("내 닉네임이에요. 친구의 닉네임#태그를 넣어 주세요");
        }
        let friend = self
            .friends
            .friends
            .clone()
            .into_iter()
            .find(|f| self.tag(f.key) == handle.tag);
        if let Some(f) = friend {
            return self.notice(format!("이미 친구예요 ({})", f.name));
        }
        if let Some(r) = self.requests.iter().find(|r| {
            r.handle.tag == handle.tag && same_nickname(&r.handle.nickname, &handle.nickname)
        }) {
            // 상대가 먼저 요청해 두었으면 그걸 받아들인다.
            let person = r.clone();
            return self.accept_request(person.key, &person.handle);
        }
        if self.social.sent.iter().any(|s| s.handle.tag == handle.tag) {
            return self.notice("이미 요청을 보냈어요");
        }
        if self.social.sent.len() >= MAX_SENT {
            return self.notice("보낸 요청이 너무 많아요. 오래된 요청을 거둔 뒤 다시 해 주세요");
        }
        self.social.sent.push(SentRequest { handle, key: None });
        self.save_social();
        // 새로 넣은 것부터 바로 찾는다.
        self.find_turn = self
            .social
            .sent
            .iter()
            .filter(|s| s.key.is_none())
            .count()
            .saturating_sub(1);
        self.push_requests();
    }

    fn decline(&mut self, key: PublicKey) {
        if self.social.declined.len() >= MAX_DECLINED {
            self.social.declined.remove(0);
        }
        self.social.declined.push(key);
        self.save_social();
    }

    fn key_of(&self, name: &str) -> Option<PublicKey> {
        let mut friends = self.friends.friends.iter();
        friends.find(|f| f.name == name).map(|f| f.key)
    }

    fn block(&mut self, key: PublicKey) {
        let person = |list: &[Person]| {
            list.iter()
                .find(|p| p.key == key)
                .map(|p| p.handle.to_string())
        };
        let name = self
            .friends
            .get(&key)
            .map(|f| f.name.clone())
            .or_else(|| person(&self.requests))
            .or_else(|| person(&self.introductions))
            .unwrap_or_else(|| format!("모르는 키 {}", key.short()));
        self.requests.retain(|r| r.key != key);
        self.introductions.retain(|r| r.key != key);
        self.incoming.retain(|i| i.info.key != key);
        self.stop_ringing(|r| r.key == key);
        self.social.sent.retain(|s| s.key != Some(key));
        self.save_social();
        // 꺼진 것처럼 보이게 한다.
        self.send_presence(key, false, false);
        self.seen.remove(&key);
        let result = self.edit_friends(|f| {
            f.block_key(&name, key);
            Ok(())
        });
        match result {
            Ok(()) => self.notice(format!("{name} 님을 차단했어요")),
            Err(e) => self.notice(format!("차단하지 못했어요: {e:#}")),
        }
    }
}

/// 서버 접속 하나를 끝날 때까지 돌린다.
async fn run_conn(
    id: u64,
    url: String,
    identity: Arc<Identity>,
    nickname: String,
    out: mpsc::UnboundedReceiver<ClientMessage>,
    events: mpsc::UnboundedSender<(u64, ConnEvent)>,
) {
    let reason = match serve_conn(id, &url, &identity, &nickname, out, &events).await {
        Ok(()) => "서버가 연결을 닫음".to_owned(),
        Err(e) => format!("{e:#}"),
    };
    let _ = events.send((id, ConnEvent::Down { reason }));
}

async fn serve_conn(
    id: u64,
    url: &str,
    identity: &Identity,
    nickname: &str,
    mut out: mpsc::UnboundedReceiver<ClientMessage>,
    events: &mpsc::UnboundedSender<(u64, ConnEvent)>,
) -> Result<()> {
    let (mut ws, nonce) = open(url).await?;
    let peer = identity.public_key();
    let hello = ClientMessage::Online {
        protocol: PROTOCOL_VERSION,
        peer,
        nickname: nickname.to_owned(),
        signature: identity.sign(&online_signing_bytes(&nonce, nickname, &peer)),
    };
    ws.send(Message::text(serde_json::to_string(&hello)?))
        .await?;
    match recv(&mut ws).await? {
        ServerMessage::Online { .. } => {
            let _ = events.send((id, ConnEvent::Up));
        }
        ServerMessage::Error { message, .. } => bail!("서버가 접속을 거절함: {message}"),
        other => bail!("서버 응답이 예상과 다름: {other:?}"),
    }
    let mut pace = Pacer::new(SEND_RATE, SEND_BURST);
    let mut heard = tokio::time::Instant::now();
    loop {
        let wait = pace.wait(Instant::now());
        tokio::select! {
            _ = tokio::time::sleep_until(heard + SERVER_SILENCE) => bail!("서버가 응답하지 않음"),
            _ = tokio::time::sleep(wait), if !wait.is_zero() => {}
            msg = out.recv(), if wait.is_zero() => {
                let Some(msg) = msg else { return Ok(()) };
                pace.take(Instant::now());
                ws.send(Message::text(serde_json::to_string(&msg)?)).await?;
            }
            incoming = ws.next() => {
                heard = tokio::time::Instant::now();
                let text = match incoming {
                    None | Some(Ok(Message::Close(_))) => return Ok(()),
                    Some(Err(e)) => return Err(e.into()),
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(_)) => continue,
                };
                let ev = match serde_json::from_str(text.as_str()) {
                    Ok(ServerMessage::Relay { from, envelope }) => ConnEvent::Relay { from, envelope },
                    Ok(ServerMessage::Found { tag, keys, .. }) => ConnEvent::Found { tag, keys },
                    Ok(ServerMessage::Error { code, message }) => {
                        log::warn!("시그널링 서버 오류 {code:?}: {message}");
                        continue;
                    }
                    Ok(_) => continue,
                    Err(e) => {
                        log::warn!("서버 메시지 형식 오류: {e}");
                        continue;
                    }
                };
                let _ = events.send((id, ev));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_is_our_public_address() {
        assert_eq!(SERVER, "wss://jojal.mojunsul.com");
    }

    #[test]
    fn rooms_are_valid_and_unique() {
        let (a, b) = (new_room().unwrap(), new_room().unwrap());
        assert!(is_valid_room_name(&a));
        assert_ne!(a, b);
    }

    /// 서버도 네트워크도 없이 로비 하나를 손으로 돌린다.
    ///
    /// 접속은 통로만 있는 가짜다. 보낸 메시지는 `sent`로 꺼내 보고, 받은 메시지는 [`Peer::say`]로 넣는다.
    struct Bench {
        lobby: Lobby,
        events: mpsc::UnboundedReceiver<LobbyEvent>,
        lines: HashMap<u64, mpsc::UnboundedReceiver<ClientMessage>>,
        _dir: tempfile::TempDir,
        _conn_rx: mpsc::UnboundedReceiver<(u64, ConnEvent)>,
        chats: mpsc::UnboundedReceiver<Input>,
    }

    /// 상대방 한 명.
    struct Peer {
        id: Identity,
        name: String,
        seq: u64,
        /// 이 사람이 고른 새의 색
        color: Option<Color>,
    }

    impl Peer {
        fn new(name: &str) -> Self {
            Self {
                id: Identity::generate().unwrap(),
                name: name.into(),
                seq: 0,
                color: None,
            }
        }

        fn key(&self) -> PublicKey {
            self.id.public_key()
        }

        fn handle(&self) -> Handle {
            Handle::of(&self.key(), &self.name).unwrap()
        }

        /// 서명한 메시지를 `conn` 접속으로 들어온 것처럼 넣는다.
        fn say(&mut self, b: &mut Bench, conn: u64, body: LobbyBody) {
            self.seq += 1;
            let envelope = LobbySignal {
                from: self.key(),
                to: b.lobby.me,
                session: "s".into(),
                seq: self.seq,
                sent_at_ms: now_ms(),
                body,
            }
            .seal(&self.id);
            let from = self.key();
            b.lobby
                .on_conn_event(conn, ConnEvent::Relay { from, envelope });
        }

        fn presence(&mut self, b: &mut Bench, conn: u64, online: bool, reply: bool) {
            let nickname = self.name.clone();
            self.say(
                b,
                conn,
                LobbyBody::Presence {
                    nickname,
                    online,
                    reply,
                    chat: false,
                    color: self.color,
                },
            );
        }

        fn request(&mut self, b: &mut Bench, conn: u64) {
            let nickname = self.name.clone();
            let color = self.color;
            self.say(b, conn, LobbyBody::FriendRequest { nickname, color });
        }

        fn ring(&mut self, b: &mut Bench, conn: u64, call: &str, room: &str) {
            self.say(
                b,
                conn,
                LobbyBody::Ring {
                    call: call.into(),
                    room: room.into(),
                    nickname: self.name.clone(),
                    others: 0,
                },
            );
        }
    }

    impl Bench {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let (conn_tx, conn_rx) = mpsc::unbounded_channel();
            let (ev_tx, events) = mpsc::unbounded_channel();
            let profile = Profile::at(dir.path());
            profile
                .save_social(&Social {
                    nickname: "나".into(),
                    ..Social::default()
                })
                .unwrap();
            let id = Arc::new(Identity::generate().unwrap());
            // 아무도 듣지 않는 주소라 시험이 이 컴퓨터 밖으로 나가지 않는다.
            let options = LobbyOptions {
                default_nickname: String::new(),
                server: "ws://127.0.0.1:1".into(),
            };
            let (chat_tx, chats) = mpsc::unbounded_channel();
            let lobby = Lobby::new(id, profile, options, conn_tx, chat_tx, ev_tx).unwrap();
            Self {
                lobby,
                events,
                lines: HashMap::new(),
                _dir: dir,
                _conn_rx: conn_rx,
                chats,
            }
        }

        /// 로비에 붙은 접속 하나와 그 접속의 친구들.
        fn with_friends(peers: &[&Peer]) -> Self {
            let mut b = Self::new();
            b.line();
            for p in peers {
                b.befriend(p);
            }
            b.quiet();
            b
        }

        fn befriend(&mut self, p: &Peer) {
            let key = p.key();
            self.lobby.edit_friends(|f| f.add(&p.name, key)).unwrap();
        }

        /// 아직 서버에 들어가지 못한 접속.
        fn dial(&mut self) -> u64 {
            let id = self.lobby.next_conn;
            self.lobby.next_conn += 1;
            let (out, rx) = mpsc::unbounded_channel();
            self.lines.insert(id, rx);
            self.lobby.conn = Some(Conn {
                id,
                up: false,
                out,
                task: tokio::spawn(async {}),
            });
            id
        }

        fn line(&mut self) -> u64 {
            let id = self.dial();
            self.lobby.on_conn_event(id, ConnEvent::Up);
            id
        }

        fn lose(&mut self, conn: u64) {
            let reason = "끊김".to_owned();
            self.lobby.on_conn_event(conn, ConnEvent::Down { reason });
        }

        fn conn_id(&self) -> Option<u64> {
            self.lobby.conn.as_ref().map(|c| c.id)
        }

        /// 지금까지 쌓인 알림과 보낸 메시지를 버린다.
        fn quiet(&mut self) {
            while self.events.try_recv().is_ok() {}
            for rx in self.lines.values_mut() {
                while rx.try_recv().is_ok() {}
            }
        }

        fn events(&mut self) -> Vec<LobbyEvent> {
            std::iter::from_fn(|| self.events.try_recv().ok()).collect()
        }

        fn notices(&mut self) -> Vec<String> {
            self.events()
                .into_iter()
                .filter_map(|e| match e {
                    LobbyEvent::Notice(n) => Some(n),
                    _ => None,
                })
                .collect()
        }

        /// `conn`으로 나간 메시지 모두.
        fn raw(&mut self, conn: u64) -> Vec<ClientMessage> {
            let rx = self.lines.get_mut(&conn).unwrap();
            std::iter::from_fn(|| rx.try_recv().ok()).collect()
        }

        /// `conn`으로 `to`에게 간 메시지의 내용 (서명을 확인하고 꺼낸다).
        fn sent(&mut self, conn: u64, to: &Peer) -> Vec<LobbyBody> {
            let me = self.lobby.me;
            self.raw(conn)
                .into_iter()
                .filter_map(|m| match m {
                    ClientMessage::Relay { to: k, envelope } if k == to.key() => Some(
                        LobbySignal::open(&envelope, &me, &k, now_ms())
                            .unwrap()
                            .body,
                    ),
                    _ => None,
                })
                .collect()
        }

        fn state(&mut self) -> LobbyState {
            self.lobby.publish_state();
            self.lobby.last_state.clone().unwrap()
        }

        fn in_call(&mut self, room: &str, members: &[&str]) {
            self.lobby.on_command(Command::SetCall(Some(CallPlace {
                room: room.into(),
                server_lost: false,
                members: members.iter().map(|m| m.to_string()).collect(),
            })));
        }

        fn ring(&mut self, name: &str) {
            self.lobby.on_command(Command::Ring { name: name.into() });
        }
    }

    fn ring_result(p: &Peer, result: RingResult) -> LobbyEvent {
        LobbyEvent::Ring {
            name: p.name.clone(),
            result,
        }
    }

    fn reply(call: &str, answer: RingAnswer) -> LobbyBody {
        LobbyBody::RingReply {
            call: call.into(),
            answer,
        }
    }

    fn request_body() -> LobbyBody {
        LobbyBody::FriendRequest {
            nickname: "나".into(),
            color: None,
        }
    }

    fn accept_body(nickname: &str) -> LobbyBody {
        LobbyBody::FriendAccept {
            nickname: nickname.into(),
        }
    }

    fn i_am_here(online: bool, reply: bool) -> LobbyBody {
        LobbyBody::Presence {
            nickname: "나".into(),
            online,
            reply,
            chat: false,
            color: None,
        }
    }

    // ── 상태와 이름 ──

    #[tokio::test]
    async fn state_is_sent_only_when_it_changes() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        let s = b.state();
        assert_eq!(s.me, Handle::of(&b.lobby.me, "나").unwrap());
        assert!(s.nickname_chosen && s.connected);
        assert_eq!(s.friends[0].tag, p.handle().tag);
        assert!(!s.friends[0].online);
        assert_eq!(b.events().len(), 1);
        b.lobby.publish_state();
        assert_eq!(b.events(), []);
        p.presence(&mut b, 0, true, false);
        assert!(b.state().friends[0].online);
        assert!(matches!(b.events()[..], [LobbyEvent::State(_)]));
    }

    #[tokio::test]
    async fn nickname_falls_back_until_one_is_chosen() {
        let mut b = Bench::new();
        b.lobby.social.nickname = String::new();
        assert_eq!(b.lobby.nickname(), "조잘");
        b.lobby.options.default_nickname = "맥북".into();
        assert_eq!(b.lobby.nickname(), "맥북");
        assert!(!b.state().nickname_chosen);
    }

    #[tokio::test]
    async fn changing_the_nickname_joins_the_lobby_again() {
        let mut b = Bench::with_friends(&[]);
        b.lobby.on_command(Command::SetNickname("나".into()));
        assert!(b.conn_id() == Some(0), "그대로면 끊지 않는다");
        b.lobby.on_command(Command::SetNickname("새이름".into()));
        // 서버는 접속할 때 들은 닉네임으로 찾아 준다
        assert_eq!(b.conn_id(), Some(1));
        assert!(!b.state().connected);
        assert_eq!(b.lobby.profile.load_social().nickname, "새이름");
    }

    // ── 접속 ──

    #[tokio::test]
    async fn friends_hear_from_me_when_the_server_connects() {
        let p = Peer::new("가");
        let mut b = Bench::new();
        b.befriend(&p);
        let id = b.dial();
        b.lobby.send_presence(p.key(), true, true);
        assert!(!b.state().connected);
        assert_eq!(b.raw(id), [], "로비에 들어가기 전에는 보내지 않는다");
        b.lobby.on_conn_event(id, ConnEvent::Up);
        assert!(b.state().connected);
        assert_eq!(b.sent(id, &p), [i_am_here(true, true)]);
    }

    #[tokio::test]
    async fn lost_server_is_tried_again_later_and_later() {
        let mut b = Bench::new();
        let mut waits = vec![];
        for _ in 0..7 {
            let now = Instant::now();
            // 기다린 시간이 지난 것으로 하면 다시 붙는다
            b.lobby.on_tick(now + Duration::from_secs(31));
            let id = b.conn_id().expect("다시 붙어야 함");
            b.lobby.on_tick(now + Duration::from_secs(31));
            assert_eq!(b.conn_id(), Some(id), "붙는 중이면 또 붙지 않는다");
            b.lose(id);
            waits.push(b.lobby.retry_at.duration_since(now).as_secs());
            b.lobby.on_tick(now);
            assert_eq!(b.conn_id(), None, "그 전에는 붙지 않는다");
        }
        assert_eq!(waits, [2, 4, 8, 16, 30, 30, 30]);
        b.line();
        assert_eq!(b.lobby.fails, 0, "붙으면 처음부터 다시 센다");
    }

    #[tokio::test]
    async fn dropped_connection_stops_working_in_the_background() {
        let mut b = Bench::new();
        b.dial();
        let conn = b.lobby.conn.as_mut().unwrap();
        conn.task = tokio::spawn(std::future::pending());
        let task = conn.task.abort_handle();
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        b.lobby.drop_conn();
        while !task.is_finished() {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn every_message_has_a_new_number() {
        let p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        b.quiet();
        for _ in 0..3 {
            b.lobby.send(p.key(), i_am_here(true, false));
        }
        // 번호가 늘지 않으면 받는 쪽이 이미 본 메시지로 보고 버린다
        let mut guard = LobbyGuard::default();
        let me = b.lobby.me;
        for m in b.raw(0) {
            let ClientMessage::Relay { to, envelope } = m else {
                panic!("{m:?}");
            };
            let signal = LobbySignal::open(&envelope, &me, &to, now_ms()).unwrap();
            assert!(guard.is_new(&signal), "{}번", signal.seq);
        }
        assert_eq!(b.lobby.seq, 3);
    }

    #[tokio::test]
    async fn friends_look_offline_while_the_server_is_lost() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.presence(&mut b, 0, true, false);
        assert!(b.state().friends[0].online);
        b.lose(0);
        let s = b.state();
        assert!(!s.connected && !s.friends[0].online);
        // 이미 버린 접속에서 늦게 온 소식은 무시한다
        let id = b.line();
        p.presence(&mut b, 0, true, false);
        b.lose(0);
        assert!(b.state().connected && !b.state().friends[0].online);
        p.presence(&mut b, id, true, false);
        assert!(b.state().friends[0].online);
    }

    // ── 켜져 있는지 ──

    #[tokio::test]
    async fn presence_is_repeated_and_answered() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        let now = Instant::now();
        b.lobby.next_presence = now;
        b.lobby.on_tick(now);
        assert_eq!(b.sent(0, &p), [i_am_here(true, true)], "모르면 답을 부탁");
        b.lobby.on_tick(now + PRESENCE_EVERY / 2);
        assert_eq!(b.sent(0, &p), []);

        p.presence(&mut b, 0, true, true);
        assert_eq!(b.sent(0, &p), [i_am_here(true, false)], "부탁받으면 답한다");
        p.presence(&mut b, 0, true, false);
        assert_eq!(b.sent(0, &p), []);
        b.lobby.on_tick(now + PRESENCE_EVERY);
        assert_eq!(b.sent(0, &p), [i_am_here(true, false)]);

        p.presence(&mut b, 0, false, false);
        assert!(!b.state().friends[0].online);
        assert_eq!(b.lobby.online_friends(), []);
    }

    #[tokio::test]
    async fn silent_friend_goes_offline() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.presence(&mut b, 0, true, false);
        assert!(b.lobby.is_online(&p.key()));
        let old = Instant::now() - PRESENCE_TIMEOUT;
        b.lobby.seen.insert(p.key(), old + Duration::from_secs(5));
        assert!(b.lobby.is_online(&p.key()));
        b.lobby.seen.insert(p.key(), old);
        assert!(!b.lobby.is_online(&p.key()));
    }

    #[tokio::test]
    async fn friends_edited_elsewhere_are_noticed() {
        let p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        let mut f = b.lobby.profile.load_friends().unwrap();
        f.block("가").unwrap();
        b.lobby.profile.save_friends(&f).unwrap();
        b.lobby.next_presence = Instant::now();
        b.lobby.on_tick(Instant::now());
        assert!(b.lobby.friends.is_blocked(&p.key()));
        assert_eq!(b.sent(0, &p), []);
    }

    // ── 친구 요청 ──

    #[tokio::test]
    async fn friend_is_found_asked_and_added() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[]);
        let handle = p.handle();
        b.lobby.on_command(Command::AddFriend(handle.clone()));
        assert_eq!(
            b.raw(0),
            [ClientMessage::Find {
                nickname: "가".into(),
                tag: handle.tag
            }]
        );
        assert!(!b.state().sent[0].delivered);
        // 서버가 엉뚱한 키와 내 키를 섞어 줘도 태그가 맞는 키만 쓴다
        let keys = vec![Peer::new("가짜").key(), b.lobby.me, p.key(), p.key()];
        b.lobby.on_conn_event(
            0,
            ConnEvent::Found {
                tag: handle.tag,
                keys,
            },
        );
        assert_eq!(b.sent(0, &p), [request_body()]);
        assert!(b.state().sent[0].delivered);
        assert_eq!(b.lobby.profile.load_social().sent[0].key, Some(p.key()));

        b.quiet();
        p.say(&mut b, 0, accept_body("가"));
        assert_eq!(
            b.events(),
            [LobbyEvent::FriendAdded {
                name: "가".into(),
                key: p.key()
            }]
        );
        assert_eq!(b.sent(0, &p), [i_am_here(true, true)]);
        assert!(b.lobby.profile.load_friends().unwrap().contains(&p.key()));
        assert!(b.lobby.profile.load_social().sent.is_empty());
    }

    #[tokio::test]
    async fn found_people_who_cannot_be_added() {
        let (friend, foe) = (Peer::new("가"), Peer::new("나쁜이"));
        let mut b = Bench::with_friends(&[&friend]);
        b.lobby
            .edit_friends(|f| {
                f.block_key("나쁜이", foe.key());
                Ok(())
            })
            .unwrap();
        for (p, word) in [(&friend, "이미 친구"), (&foe, "차단한 사람")] {
            b.lobby.social.sent = vec![SentRequest {
                handle: p.handle(),
                key: None,
            }];
            b.lobby.on_found(p.handle().tag, vec![p.key()]);
            let notices = b.notices();
            assert!(notices[0].contains(word), "{notices:?}");
            assert!(b.lobby.social.sent.is_empty());
        }
        // 아무도 못 찾았으면 켜질 때까지 기다린다
        let p = Peer::new("다");
        b.lobby.social.sent = vec![SentRequest {
            handle: p.handle(),
            key: None,
        }];
        b.lobby.on_found(p.handle().tag, vec![]);
        b.lobby.on_found(friend.handle().tag, vec![friend.key()]);
        assert_eq!(b.lobby.social.sent.len(), 1);
        assert_eq!(b.events(), []);
    }

    #[tokio::test]
    async fn requests_are_retried_a_few_at_a_time() {
        let mut b = Bench::with_friends(&[]);
        let known = Peer::new("아는이");
        let people: Vec<_> = (0..5).map(|i| Peer::new(&format!("p{i}"))).collect();
        b.lobby.social.sent = people
            .iter()
            .map(|p| SentRequest {
                handle: p.handle(),
                key: None,
            })
            .collect();
        b.lobby.social.sent.push(SentRequest {
            handle: known.handle(),
            key: Some(known.key()),
        });
        let mut asked = vec![];
        let now = Instant::now();
        for round in 0..3u32 {
            b.lobby.on_tick(now + REQUEST_EVERY * round);
            // 같은 시각에 또 불려도 다시 보내지 않는다
            b.lobby.on_tick(now + REQUEST_EVERY * round);
            let mut requests = 0;
            for m in b.raw(0) {
                match m {
                    ClientMessage::Find { nickname, .. } => asked.push(nickname),
                    ClientMessage::Relay { to, .. } if to == known.key() => requests += 1,
                    other => panic!("{other:?}"),
                }
            }
            assert_eq!(requests, 1);
        }
        assert_eq!(
            asked,
            ["p0", "p1", "p2", "p3", "p4", "p0", "p1", "p2", "p3"]
        );
    }

    #[tokio::test]
    async fn incoming_request_is_shown_once_and_can_be_accepted() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[]);
        p.request(&mut b, 0);
        p.request(&mut b, 0);
        let person = Person {
            key: p.key(),
            handle: p.handle(),
            introduced_by: None,
            color: None,
        };
        assert_eq!(b.events(), [LobbyEvent::Request(person.clone())]);
        assert_eq!(b.state().requests, [person]);
        b.quiet();
        b.lobby.on_command(Command::AnswerRequest(p.key(), true));
        assert!(b.lobby.friends.contains(&p.key()));
        assert!(b.lobby.requests.is_empty());
        assert_eq!(b.sent(0, &p), [i_am_here(true, true), accept_body("나")]);
        // 친구가 답을 못 받아 다시 물으면 다시 답한다
        p.request(&mut b, 0);
        assert_eq!(b.sent(0, &p), [accept_body("나")]);
        // 없는 요청에 답해도 아무 일 없다
        b.lobby
            .on_command(Command::AnswerRequest(Peer::new("x").key(), true));
        assert_eq!(b.lobby.friends.friends.len(), 1);
    }

    #[tokio::test]
    async fn declined_person_is_not_asked_about_again() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[]);
        p.request(&mut b, 0);
        b.quiet();
        b.lobby.on_command(Command::AnswerRequest(p.key(), false));
        assert_eq!(b.sent(0, &p), [], "거절했다고 알리지 않는다");
        p.request(&mut b, 0);
        assert_eq!(b.events(), []);
        assert_eq!(b.lobby.profile.load_social().declined, [p.key()]);
        // 목록은 끝없이 늘지 않고 오래된 것부터 버린다
        for _ in 0..MAX_DECLINED {
            b.lobby.social.declined.push(b.lobby.me);
        }
        b.lobby.social.declined.truncate(MAX_DECLINED);
        b.lobby.decline(Peer::new("x").key());
        assert_eq!(b.lobby.social.declined.len(), MAX_DECLINED);
        assert!(!b.lobby.social.declined.contains(&p.key()));
    }

    #[tokio::test]
    async fn asking_each_other_makes_friends_at_once() {
        // 내가 태그로 찾는 중이거나 이미 키를 아는 사람이 나에게 요청하면 묻지 않는다
        for key_known in [false, true] {
            let mut p = Peer::new("가");
            let mut b = Bench::with_friends(&[]);
            b.lobby.social.sent = vec![SentRequest {
                handle: p.handle(),
                key: key_known.then(|| p.key()),
            }];
            p.request(&mut b, 0);
            assert!(b.lobby.friends.contains(&p.key()));
            assert!(b.lobby.social.sent.is_empty());
            assert!(b.sent(0, &p).contains(&accept_body("나")));
        }
        // 요청이 먼저 와 있을 때 같은 사람을 추가해도 마찬가지
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[]);
        p.request(&mut b, 0);
        b.lobby.on_command(Command::AddFriend(p.handle()));
        assert!(b.lobby.friends.contains(&p.key()));
    }

    #[tokio::test]
    async fn becoming_friends_leaves_other_people_alone() {
        let mut p = Peer::new("가");
        let (mut q, r, found) = (Peer::new("나"), Peer::new("다"), Peer::new("라"));
        let mut b = Bench::with_friends(&[]);
        let sent = |who: &Peer, key| SentRequest {
            handle: who.handle(),
            key,
        };
        b.lobby.social.sent = vec![
            sent(&p, None),
            sent(&p, Some(p.key())),
            sent(&r, None),
            sent(&found, Some(found.key())),
        ];
        b.lobby.social.declined = vec![p.key(), r.key()];
        for who in [&p, &r] {
            b.lobby.introductions.push(Person {
                key: who.key(),
                handle: who.handle(),
                introduced_by: Some("마".into()),
                color: None,
            });
        }
        q.request(&mut b, 0);
        assert_eq!(
            b.lobby.requests.len(),
            1,
            "내가 요청한 사람이 아니면 묻는다"
        );
        b.lobby.become_friends(p.key(), &p.handle());
        assert!(b.lobby.friends.contains(&p.key()));
        assert_eq!(b.lobby.requests[0].key, q.key());
        assert_eq!(b.lobby.introductions.len(), 1);
        assert_eq!(b.lobby.introductions[0].key, r.key());
        assert_eq!(
            b.lobby.social.sent,
            [sent(&r, None), sent(&found, Some(found.key()))]
        );
        assert_eq!(b.lobby.social.declined, [r.key()]);
        // 이미 요청해 둔 사람이 먼저 요청하면 묻지 않고 친구가 된다
        p = r;
        b.lobby.social.declined.clear();
        p.request(&mut b, 0);
        assert!(b.lobby.friends.contains(&p.key()));
    }

    #[tokio::test]
    async fn adding_who_asked_me_first_needs_the_same_nickname() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[]);
        p.request(&mut b, 0);
        // 태그만 같고 닉네임이 다르면 다른 사람을 찾는 것일 수 있다
        let other = Handle::of(&p.key(), "나").unwrap();
        b.lobby.on_command(Command::AddFriend(other));
        assert!(b.lobby.friends.friends.is_empty());
        assert_eq!(b.lobby.requests.len(), 1);
        b.lobby.on_command(Command::AddFriend(p.handle()));
        assert!(b.lobby.friends.contains(&p.key()));
    }

    #[tokio::test]
    async fn requests_do_not_pile_up() {
        let mut b = Bench::with_friends(&[]);
        for i in 0..MAX_REQUESTS + 1 {
            // 모르는 사람의 메시지 속도 제한에 걸리지 않게 통을 채워 준다
            b.lobby.strangers = Pacer::new(STRANGER_RATE, STRANGER_BURST);
            Peer::new(&format!("p{i}")).request(&mut b, 0);
        }
        assert_eq!(b.lobby.requests.len(), MAX_REQUESTS);
        assert_eq!(b.events().len(), MAX_REQUESTS);
    }

    #[tokio::test]
    async fn strangers_are_slowed_down_but_friends_are_not() {
        let mut friend = Peer::new("가");
        let mut b = Bench::with_friends(&[&friend]);
        for i in 0..STRANGER_BURST as usize + 9 {
            Peer::new(&format!("p{i}")).request(&mut b, 0);
        }
        // 시험이 몇 초 걸리면 그만큼(1초에 하나)만 더 들어온다
        let got = b.lobby.requests.len();
        assert!((10..19).contains(&got), "{got}");
        for _ in 0..30 {
            friend.presence(&mut b, 0, true, true);
        }
        assert_eq!(b.sent(0, &friend).len(), 30);
    }

    #[tokio::test]
    async fn adding_a_friend_can_be_refused() {
        let friend = Peer::new("가");
        let mut b = Bench::with_friends(&[&friend]);
        let say = |b: &mut Bench, handle: Handle| {
            b.lobby.on_command(Command::AddFriend(handle));
            b.notices()
        };
        let mine = Handle::of(&b.lobby.me, "나").unwrap();
        assert!(say(&mut b, mine)[0].contains("내 닉네임"));
        assert!(say(&mut b, friend.handle())[0].contains("이미 친구"));
        let p = Peer::new("다");
        assert!(say(&mut b, p.handle()).is_empty());
        assert!(say(&mut b, p.handle())[0].contains("이미 요청"));
        while b.lobby.social.sent.len() < MAX_SENT {
            b.lobby.social.sent.push(SentRequest {
                handle: Peer::new("x").handle(),
                key: None,
            });
        }
        assert!(say(&mut b, Peer::new("라").handle())[0].contains("너무 많아요"));
        assert_eq!(b.lobby.social.sent.len(), MAX_SENT);
        b.lobby.on_command(Command::CancelRequest(p.handle()));
        assert_eq!(b.lobby.social.sent.len(), MAX_SENT - 1);
        assert_eq!(b.lobby.profile.load_social().sent.len(), MAX_SENT - 1);
        // 자리가 나면 새로 넣은 사람부터 찾는다
        b.quiet();
        let new = Peer::new("새사람");
        assert!(say(&mut b, new.handle()).is_empty());
        // 소개받은 사람을 추가할 때도 같은 상한을 지킨다
        assert_eq!(b.lobby.social.sent.len(), MAX_SENT);
        let person = Peer::new("소개");
        b.lobby.introductions.push(Person {
            key: person.key(),
            handle: person.handle(),
            introduced_by: None,
            color: None,
        });
        b.lobby
            .on_command(Command::AnswerIntroduction(person.key(), true));
        assert_eq!(b.lobby.social.sent.len(), MAX_SENT);
        let ClientMessage::Find { nickname, .. } = &b.raw(0)[0] else {
            panic!("찾기여야 함");
        };
        assert_eq!(nickname, "새사람");
    }

    #[tokio::test]
    async fn accept_from_someone_i_did_not_ask_is_ignored() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[]);
        p.say(&mut b, 0, accept_body("가"));
        assert!(!b.lobby.friends.contains(&p.key()));
        // 친구가 아닌 사람의 전화와 접속 알림도 무시한다
        p.presence(&mut b, 0, true, true);
        p.ring(&mut b, 0, "c", "방");
        assert_eq!(b.events(), []);
        assert_eq!(b.raw(0), []);
        assert!(b.lobby.seen.is_empty());
    }

    #[tokio::test]
    async fn removed_friend_is_forgotten() {
        let p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        b.lobby.on_command(Command::RemoveFriend("가".into()));
        assert!(b.lobby.friends.friends.is_empty());
        assert!(b.lobby.profile.load_friends().unwrap().friends.is_empty());
    }

    // ── 차단 ──

    #[tokio::test]
    async fn blocked_person_disappears_and_sees_me_offline() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.presence(&mut b, 0, true, false);
        p.ring(&mut b, 0, "c", "방");
        b.quiet();
        b.lobby.on_command(Command::BlockKey(p.key()));
        assert_eq!(b.sent(0, &p), [i_am_here(false, false)]);
        assert!(b.notices()[0].contains("가 님을 차단"));
        assert!(b.lobby.incoming.is_empty() && b.lobby.seen.is_empty());
        assert_eq!(b.state().blocked, ["가"]);
        p.request(&mut b, 0);
        p.ring(&mut b, 0, "c2", "방");
        assert!(b.lobby.requests.is_empty() && b.lobby.incoming.is_empty());
        b.lobby.on_command(Command::Unblock("가".into()));
        assert!(b.state().blocked.is_empty());
        p.request(&mut b, 0);
        assert_eq!(b.lobby.requests.len(), 1, "풀면 다시 요청할 수 있다");
    }

    #[tokio::test]
    async fn stranger_is_blocked_under_the_name_i_saw() {
        let (mut a, by, c, d) = (
            Peer::new("가"),
            Peer::new("나"),
            Peer::new("다"),
            Peer::new("라"),
        );
        let mut b = Bench::with_friends(&[&by]);
        a.request(&mut b, 0);
        b.in_call("방", &["나"]);
        b.lobby.on_introduce(by.key(), c.key(), "다", None);
        b.lobby.social.sent = vec![SentRequest {
            handle: c.handle(),
            key: Some(c.key()),
        }];
        let mut waiting = Peer::new("마");
        waiting.request(&mut b, 0);
        for k in [a.key(), c.key(), d.key()] {
            b.lobby.on_command(Command::BlockKey(k));
        }
        assert_eq!(b.state().requests.len(), 1);
        assert_eq!(b.lobby.requests.remove(0).key, waiting.key());
        assert_eq!(
            b.state().blocked,
            [
                a.handle().to_string(),
                c.handle().to_string(),
                format!("모르는 키 {}", d.key().short())
            ]
        );
        assert!(b.lobby.requests.is_empty() && b.lobby.introductions.is_empty());
        assert!(b.lobby.social.sent.is_empty());
    }

    // ── 받은 메시지 확인 ──

    #[tokio::test]
    async fn repeated_and_forged_messages_are_dropped() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.ring(&mut b, 0, "c", "방");
        // 같은 번호의 메시지가 또 오면 두 번 처리하지 않는다
        p.seq -= 1;
        p.presence(&mut b, 0, true, true);
        assert_eq!(b.events().len(), 1);
        assert_eq!(b.sent(0, &p), []);
        // 남의 이름으로 보낸 것
        let envelope = Envelope {
            payload: "{}".into(),
            signature: String::new(),
        };
        let from = p.key();
        b.lobby
            .on_conn_event(0, ConnEvent::Relay { from, envelope });
        assert_eq!(b.events(), []);
    }

    // ── 전화 ──

    #[tokio::test]
    async fn incoming_call_rings_once_and_is_answered_the_same_way() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.ring(&mut b, 0, "c", "방");
        p.ring(&mut b, 0, "c", "방");
        let info = IncomingCall {
            call: "c".into(),
            name: "가".into(),
            key: p.key(),
            others: 0,
            room: "방".into(),
        };
        assert_eq!(b.events(), [LobbyEvent::IncomingCall(info)]);
        let answer = |accept| Command::AnswerCall {
            call: "c".into(),
            accept,
        };
        b.lobby.on_command(answer(false));
        assert_eq!(b.sent(0, &p), [reply("c", RingAnswer::Declined)]);
        // 답이 사라져 다시 울리면 같은 답. 이미 답한 전화는 다시 바꿀 수 없다
        b.lobby.on_command(answer(true));
        p.ring(&mut b, 0, "c", "방");
        assert_eq!(b.sent(0, &p), [reply("c", RingAnswer::Declined)]);
        assert_eq!(b.events(), []);
        p.ring(&mut b, 0, "d", "방");
        b.lobby.on_command(Command::AnswerCall {
            call: "d".into(),
            accept: true,
        });
        assert_eq!(b.sent(0, &p), [reply("d", RingAnswer::Accepted)]);
        // 답은 32개까지만 기억한다
        for i in 0..40 {
            b.lobby
                .reply_ring(p.key(), format!("x{i}"), RingAnswer::Busy);
        }
        assert_eq!(b.lobby.answered.len(), 32);
        assert_eq!(b.lobby.answered[0].0, "x8");
    }

    #[tokio::test]
    async fn call_is_missed_when_cancelled_or_silent() {
        let (mut p, mut q) = (Peer::new("가"), Peer::new("나"));
        let mut b = Bench::with_friends(&[&p, &q]);
        let missed = |call: &str, name: &str| LobbyEvent::CallMissed {
            call: call.into(),
            name: name.into(),
        };
        p.ring(&mut b, 0, "c", "방");
        b.quiet();
        let cancel = |call: &str| LobbyBody::RingCancel { call: call.into() };
        q.say(&mut b, 0, cancel("c"));
        p.say(&mut b, 0, cancel("d"));
        assert_eq!(b.events(), [], "건 사람만, 그 전화만 거둘 수 있다");
        p.say(&mut b, 0, cancel("c"));
        assert_eq!(b.events(), [missed("c", "가")]);

        p.ring(&mut b, 0, "e", "방");
        b.quiet();
        let heard = b.lobby.incoming[0].heard;
        b.lobby.on_tick(heard + INCOMING_TIMEOUT);
        assert_eq!(b.events(), []);
        b.lobby
            .on_tick(heard + INCOMING_TIMEOUT + Duration::from_millis(1));
        assert_eq!(b.events(), [missed("e", "가")]);
    }

    #[tokio::test]
    async fn strange_calls_are_ignored() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.ring(&mut b, 0, &"c".repeat(65), "방");
        p.ring(&mut b, 0, "c", "빈 칸");
        assert_eq!(b.events(), []);
        p.say(
            &mut b,
            0,
            LobbyBody::Ring {
                call: "c".repeat(64),
                room: "방".into(),
                nickname: "가".into(),
                others: 1000,
            },
        );
        assert!(matches!(
            &b.events()[..],
            [LobbyEvent::IncomingCall(i)] if i.others == MAX_ROOM_PEERS as u32
        ));
    }

    #[tokio::test]
    async fn calling_too_often_stops_ringing() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        for i in 0..RINGS_PER_MINUTE + 1 {
            p.ring(&mut b, 0, &format!("c{i}"), "방");
        }
        assert_eq!(b.events().len(), RINGS_PER_MINUTE);
        assert_eq!(b.sent(0, &p), [reply("c5", RingAnswer::Declined)]);
        // 1분이 지나면 다시 울린다
        let log = b.lobby.ring_log.get_mut(&p.key()).unwrap();
        for t in log.iter_mut() {
            *t -= Duration::from_secs(60);
        }
        p.ring(&mut b, 0, "c6", "방");
        assert_eq!(b.events().len(), 1);
    }

    #[tokio::test]
    async fn busy_while_in_another_call() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        b.in_call("여기", &["나"]);
        p.ring(&mut b, 0, "c", "저기");
        assert_eq!(b.sent(0, &p), [reply("c", RingAnswer::Busy)]);
        assert_eq!(
            b.events(),
            [LobbyEvent::MissedWhileBusy { name: "가".into() }]
        );
        // 같은 방으로 부르는 것이면 이미 온 것이다
        p.ring(&mut b, 0, "d", "여기");
        assert_eq!(b.sent(0, &p), [reply("d", RingAnswer::Accepted)]);
        assert_eq!(b.events(), []);
        for i in 0..RINGS_PER_MINUTE {
            p.ring(&mut b, 0, &format!("e{i}"), "저기");
        }
        assert_eq!(
            b.events().len(),
            RINGS_PER_MINUTE - 1,
            "알림도 너무 자주는 안 한다"
        );
    }

    #[tokio::test]
    async fn my_call_rings_until_answered() {
        for (answer, result) in [
            (RingAnswer::Accepted, RingResult::Accepted),
            (RingAnswer::Declined, RingResult::Declined),
            (RingAnswer::Busy, RingResult::Busy),
        ] {
            let (mut p, mut q) = (Peer::new("가"), Peer::new("나"));
            let mut b = Bench::with_friends(&[&p, &q]);
            b.ring("가");
            assert_eq!(b.events(), [], "통화 중이 아니면 부를 방이 없다");
            b.in_call("방", &["다"]);
            b.ring("가");
            assert_eq!(b.events(), [ring_result(&p, RingResult::Offline)]);
            p.presence(&mut b, 0, true, false);
            b.ring("모르는 사람");
            b.ring("가");
            b.ring("가");
            let sent = b.sent(0, &p);
            let [LobbyBody::Ring {
                call,
                room,
                nickname,
                others,
            }] = &sent[..]
            else {
                panic!("한 번만 울려야 함: {sent:?}");
            };
            assert_eq!((room.as_str(), nickname.as_str(), *others), ("방", "나", 1));
            let started = b.lobby.ringing[0].started;
            b.lobby.next_presence = started + Duration::from_secs(1000);
            b.lobby
                .on_tick(started + RING_EVERY - Duration::from_millis(1));
            assert_eq!(b.sent(0, &p), []);
            b.lobby.on_tick(started + RING_EVERY);
            assert_eq!(b.sent(0, &p).len(), 1);
            let call = call.clone();
            q.say(&mut b, 0, reply(&call, answer));
            p.say(&mut b, 0, reply("다른 전화", answer));
            assert_eq!(b.events(), [], "부른 사람의 답만 받는다");
            p.say(&mut b, 0, reply(&call, answer));
            assert_eq!(b.events(), [ring_result(&p, result)]);
            assert!(b.lobby.ringing.is_empty());
        }
    }

    #[tokio::test]
    async fn unanswered_call_gives_up() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.presence(&mut b, 0, true, false);
        b.in_call("방", &[]);
        b.ring("가");
        b.quiet();
        let (started, call) = (b.lobby.ringing[0].started, b.lobby.ringing[0].call.clone());
        b.lobby.keep_ringing(started + RING_TIMEOUT);
        assert_eq!(b.sent(0, &p).len(), 1);
        b.lobby
            .keep_ringing(started + RING_TIMEOUT + Duration::from_millis(1));
        assert_eq!(b.sent(0, &p), [LobbyBody::RingCancel { call }]);
        assert_eq!(b.events(), [ring_result(&p, RingResult::NoAnswer)]);
    }

    #[tokio::test]
    async fn friend_who_rings_while_i_am_busy_is_told_so() {
        // (이미 연결된 사람, 내가 부르는 사람)
        for (members, ringing) in [(&[][..], "나"), (&["다"][..], "가")] {
            let (mut p, mut q) = (Peer::new("가"), Peer::new("나"));
            let mut b = Bench::with_friends(&[&p, &q]);
            p.presence(&mut b, 0, true, false);
            q.presence(&mut b, 0, true, false);
            b.in_call("방", members);
            b.ring(ringing);
            b.quiet();
            p.ring(&mut b, 0, "c", "딴방");
            assert_eq!(
                b.sent(0, &p),
                [LobbyBody::RingReply {
                    call: "c".into(),
                    answer: RingAnswer::Busy
                }]
            );
            let name = "가".to_owned();
            assert_eq!(b.events(), [LobbyEvent::MissedWhileBusy { name }]);
        }
    }

    #[tokio::test]
    async fn hanging_up_cancels_the_ringing() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.presence(&mut b, 0, true, false);
        b.in_call("방", &[]);
        b.ring("가");
        let call = b.lobby.ringing[0].call.clone();
        b.quiet();
        b.in_call("방", &["나"]);
        assert_eq!(b.sent(0, &p), [], "같은 통화면 계속 울린다");
        assert_eq!(b.lobby.ringing.len(), 1);
        b.lobby.on_command(Command::SetCall(None));
        assert_eq!(b.sent(0, &p), [LobbyBody::RingCancel { call }]);
        assert!(b.lobby.ringing.is_empty());
    }

    #[tokio::test]
    async fn blocking_or_removing_a_friend_cancels_my_call_to_them() {
        for block in [true, false] {
            let (mut p, mut q) = (Peer::new("가"), Peer::new("나"));
            let mut b = Bench::with_friends(&[&p, &q]);
            p.presence(&mut b, 0, true, false);
            q.presence(&mut b, 0, true, false);
            b.in_call("방", &[]);
            b.ring("가");
            b.ring("나");
            let call = b.lobby.ringing[0].call.clone();
            b.quiet();
            b.lobby.on_command(if block {
                Command::BlockKey(p.key())
            } else {
                Command::RemoveFriend("가".into())
            });
            let cancel = LobbyBody::RingCancel { call };
            let sent = b.sent(0, &p);
            assert_eq!(sent.iter().filter(|m| **m == cancel).count(), 1);
            assert_eq!(b.lobby.ringing.len(), 1);
            let now = Instant::now();
            b.lobby.keep_ringing(now + RING_EVERY);
            assert_eq!(b.sent(0, &p), [], "더는 울리지 않는다");
            b.lobby.keep_ringing(now + RING_EVERY * 2);
            assert_eq!(b.sent(0, &q).len(), 1, "다른 친구는 계속 울린다");
        }
    }

    #[tokio::test]
    async fn nobody_can_be_invited_after_the_room_is_lost() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.presence(&mut b, 0, true, false);
        let call = |server_lost, members: &[&str]| {
            Command::SetCall(Some(CallPlace {
                room: "방".into(),
                server_lost,
                members: members.iter().map(|m| m.to_string()).collect(),
            }))
        };
        b.lobby.on_command(call(true, &[]));
        b.ring("가");
        assert_eq!(b.events(), [ring_result(&p, RingResult::Unreachable)]);
        assert!(b.lobby.ringing.is_empty());
        // 이미 통화에 있는 사람은 부르지 않는다
        b.lobby.on_command(call(false, &["가"]));
        b.ring("가");
        assert_eq!(b.events(), []);
        assert!(b.lobby.ringing.is_empty());
    }

    /// 나보다 키가 작은(또는 큰) 사람을 뽑는다.
    fn peer_with_key(me: PublicKey, smaller: bool) -> Peer {
        loop {
            let p = Peer::new("가");
            if (p.key() < me) == smaller {
                return p;
            }
        }
    }

    #[tokio::test]
    async fn calling_each_other_meets_in_one_room() {
        // 내가 먼저 걸었는데 상대 전화가 늦게 오거나, 걸려는 순간 상대 전화가 이미 와 있거나
        for mine_first in [true, false] {
            for peer_smaller in [true, false] {
                let mut b = Bench::with_friends(&[]);
                let mut p = peer_with_key(b.lobby.me, peer_smaller);
                b.befriend(&p);
                p.presence(&mut b, 0, true, false);
                if mine_first {
                    b.in_call("내방", &[]);
                    b.ring("가");
                    b.quiet();
                    p.ring(&mut b, 0, "c", "저방");
                } else {
                    p.ring(&mut b, 0, "c", "저방");
                    b.in_call("내방", &[]);
                    b.quiet();
                    b.ring("가");
                }
                let events = b.events();
                let sent = b.sent(0, &p);
                let case = format!("{mine_first} {peer_smaller}");
                if peer_smaller {
                    // 키가 작은 쪽의 방으로 내가 간다
                    assert!(
                        matches!(&events[..], [LobbyEvent::JoinInstead(i)] if i.room == "저방"),
                        "{case}: {events:?}"
                    );
                    assert_eq!(sent, [reply("c", RingAnswer::Accepted)], "{case}");
                } else {
                    // 내 방에서 기다리고, 내 전화는 계속 울린다
                    assert_eq!(events, [], "{case}");
                    assert_eq!(b.lobby.ringing.len(), 1, "{case}");
                    assert!(!sent
                        .iter()
                        .any(|m| matches!(m, LobbyBody::RingReply { .. })));
                }
                assert!(b.lobby.incoming.is_empty(), "{case}");
            }
        }
    }

    // ── 소개 ──

    #[tokio::test]
    async fn friends_in_a_call_are_introduced_once() {
        let (mut p, q) = (Peer::new("가"), Peer::new("나나"));
        let mut b = Bench::with_friends(&[&p, &q]);
        p.name = "가짜이름".into();
        p.presence(&mut b, 0, true, false);
        b.in_call("방", &["가"]);
        assert_eq!(b.raw(0), []);
        b.in_call("방", &["가", "나나"]);
        let intro = |who: &Peer, nickname: &str| LobbyBody::Introduce {
            key: who.key(),
            nickname: nickname.into(),
            color: who.color,
        };
        let me = b.lobby.me;
        let got: Vec<_> = b
            .raw(0)
            .into_iter()
            .map(|m| match m {
                ClientMessage::Relay { to, envelope } => {
                    let s = LobbySignal::open(&envelope, &me, &to, now_ms()).unwrap();
                    (to, s.body)
                }
                other => panic!("{other:?}"),
            })
            .collect();
        // 내가 붙인 이름이 아니라 그 사람이 스스로 알린 닉네임으로 소개한다
        assert_eq!(
            got,
            [
                (p.key(), intro(&q, "나나")),
                (q.key(), intro(&p, "가짜이름"))
            ]
        );
        b.in_call("방", &["가", "나나"]);
        assert_eq!(b.raw(0), []);
        b.in_call("새방", &["가", "나나"]);
        assert_eq!(b.raw(0).len(), 2, "새 통화면 다시 소개한다");
    }

    #[tokio::test]
    async fn tag_in_my_name_for_a_friend_is_not_a_nickname() {
        let p = Peer::new("가");
        let mut b = Bench::with_friends(&[]);
        b.lobby
            .edit_friends(|f| f.add("민수#abc", p.key()))
            .unwrap();
        assert_eq!(b.lobby.friend_nickname(&p.key()).as_deref(), Some("민수"));
        assert_eq!(b.lobby.friend_nickname(&Peer::new("x").key()), None);
    }

    #[tokio::test]
    async fn introduced_person_can_be_added_or_ignored() {
        let (mut by, mut c, d) = (Peer::new("가"), Peer::new("다"), Peer::new("라"));
        let mut b = Bench::with_friends(&[&by]);
        let intro = |who: &Peer| LobbyBody::Introduce {
            key: who.key(),
            nickname: who.name.clone(),
            color: who.color,
        };
        by.say(&mut b, 0, intro(&c));
        assert_eq!(b.events(), [], "통화 중이 아니면 소개를 받지 않는다");
        b.in_call("방", &["가"]);
        by.say(&mut b, 0, intro(&c));
        by.say(&mut b, 0, intro(&c));
        let me = b.lobby.me;
        for key in [me, by.key()] {
            by.say(
                &mut b,
                0,
                LobbyBody::Introduce {
                    key,
                    nickname: "가".into(),
                    color: None,
                },
            );
        }
        let person = Person {
            key: c.key(),
            handle: c.handle(),
            introduced_by: Some("가".into()),
            color: None,
        };
        assert_eq!(b.events(), [LobbyEvent::Introduced(person)]);

        // 무시하면 이번 통화에서는 다시 묻지 않는다
        b.lobby
            .on_command(Command::AnswerIntroduction(c.key(), false));
        by.say(&mut b, 0, intro(&c));
        assert_eq!(b.events(), []);
        // 더하면 바로 요청을 보낸다 (전에 거절했더라도)
        by.say(&mut b, 0, intro(&d));
        b.lobby.social.declined = vec![d.key()];
        b.quiet();
        b.lobby
            .on_command(Command::AnswerIntroduction(d.key(), true));
        assert_eq!(b.sent(0, &d), [request_body()]);
        assert!(b.lobby.social.declined.is_empty());
        assert!(b.lobby.introductions.is_empty());
        // 통화가 바뀌면 무시한 것도 잊는다
        b.in_call("새방", &["가"]);
        by.say(&mut b, 0, intro(&c));
        assert_eq!(b.lobby.introductions.len(), 1);
        // 소개받은 사람이 먼저 요청하면 요청 하나로 합친다
        c.request(&mut b, 0);
        assert!(b.lobby.introductions.is_empty());
        assert_eq!(b.lobby.requests.len(), 1);
        // 소개와 요청이 겹쳐 있을 때 소개를 받아들이면 친구가 된다
        by.say(&mut b, 0, intro(&c));
        b.lobby
            .on_command(Command::AnswerIntroduction(c.key(), true));
        assert!(b.lobby.friends.contains(&c.key()));
        assert!(b.lobby.requests.is_empty());
    }

    #[tokio::test]
    async fn introductions_do_not_pile_up() {
        let by = Peer::new("가");
        let mut b = Bench::with_friends(&[&by]);
        b.in_call("방", &["가"]);
        for _ in 0..MAX_INTRODUCTIONS + 1 {
            b.lobby
                .on_introduce(by.key(), Peer::new("x").key(), "x", None);
        }
        assert_eq!(b.lobby.introductions.len(), MAX_INTRODUCTIONS);
    }

    // ── 손잡이 ──

    #[tokio::test]
    async fn handle_checks_input_before_sending() {
        let (commands, mut rx) = mpsc::unbounded_channel();
        let h = LobbyHandle { commands };
        let p = Peer::new("가");
        assert!(h.set_nickname("a/b").is_err());
        assert!(h.add_friend("태그없음").is_err());
        assert!(rx.try_recv().is_err());

        h.set_nickname(" 가 ").unwrap();
        assert!(matches!(rx.try_recv(), Ok(Command::SetNickname(n)) if n == "가"));
        h.add_friend(&p.handle().to_string()).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Command::AddFriend(x)) if x == p.handle()));
        h.cancel_request(&p.handle());
        assert!(matches!(rx.try_recv(), Ok(Command::CancelRequest(x)) if x == p.handle()));
        h.answer_request(p.key(), true);
        assert!(matches!(rx.try_recv(), Ok(Command::AnswerRequest(_, true))));
        h.answer_introduction(p.key(), false);
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::AnswerIntroduction(_, false))
        ));
        h.remove_friend("가");
        assert!(matches!(rx.try_recv(), Ok(Command::RemoveFriend(n)) if n == "가"));
        h.block(p.key());
        assert!(matches!(rx.try_recv(), Ok(Command::BlockKey(k)) if k == p.key()));
        h.unblock("가");
        assert!(matches!(rx.try_recv(), Ok(Command::Unblock(n)) if n == "가"));
        h.ring("가");
        assert!(matches!(rx.try_recv(), Ok(Command::Ring { name }) if name == "가"));
        h.answer_call("c", true);
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::AnswerCall { call, accept: true }) if call == "c"
        ));
        h.set_call(None);
        assert!(matches!(rx.try_recv(), Ok(Command::SetCall(None))));
    }

    #[tokio::test]
    async fn closing_the_app_tells_online_friends() {
        let (mut p, q) = (Peer::new("가"), Peer::new("나"));
        let mut b = Bench::with_friends(&[&p, &q]);
        p.presence(&mut b, 0, true, false);
        b.in_call("방", &[]);
        b.ring("가");
        let call = b.lobby.ringing[0].call.clone();
        b.quiet();
        let me = b.lobby.me;
        let (commands, cmd_rx) = mpsc::unbounded_channel();
        let mut line = b.lines.remove(&0).unwrap();
        let running = tokio::spawn(b.lobby.run(cmd_rx, b._conn_rx, mpsc::unbounded_channel().1));
        LobbyHandle { commands }.shutdown().await;
        running.await.unwrap();
        let mut bodies = vec![];
        while let Ok(ClientMessage::Relay { to, envelope }) = line.try_recv() {
            assert_eq!(to, p.key(), "꺼져 있는 친구에게는 보내지 않는다");
            bodies.push(
                LobbySignal::open(&envelope, &me, &to, now_ms())
                    .unwrap()
                    .body,
            );
        }
        assert_eq!(
            bodies,
            [LobbyBody::RingCancel { call }, i_am_here(false, false)]
        );
    }

    // ── 새의 색 ──

    const SKY: Color = Color([0x6F, 0xA6, 0xCC]);
    const RED: Color = Color([0xC8, 0x55, 0x3D]);

    /// 나간 소식에 실린 내 색.
    fn told(sent: Vec<LobbyBody>) -> Vec<Option<Color>> {
        let color = |b| match b {
            LobbyBody::Presence { color, .. } | LobbyBody::FriendRequest { color, .. } => color,
            other => panic!("{other:?}"),
        };
        sent.into_iter().map(color).collect()
    }

    #[tokio::test]
    async fn my_color_is_kept_and_friends_hear_it_soon() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.presence(&mut b, 0, true, false);
        let now = Instant::now();
        b.lobby.next_presence = now + PRESENCE_EVERY;
        assert_eq!(b.state().color, None);
        b.lobby.on_command(Command::SetColor(SKY));
        assert_eq!(b.state().color, Some(SKY));
        assert_eq!(b.lobby.profile.load_social().color, Some(SKY));
        assert_eq!(b.lobby.profile.load_social().nickname, "나");
        assert_eq!(b.conn_id(), Some(0), "서버에 다시 붙지 않는다");
        b.lobby.on_tick(now + Duration::from_secs(2));
        assert_eq!(told(b.sent(0, &p)), [Some(SKY)]);
        // 그 뒤로는 평소처럼 알린다
        b.lobby.on_tick(now + Duration::from_secs(4));
        assert_eq!(told(b.sent(0, &p)), []);
        p.presence(&mut b, 0, true, true);
        assert_eq!(told(b.sent(0, &p)), [Some(SKY)], "물으면 색도 답한다");
    }

    #[tokio::test]
    async fn many_changes_in_a_row_are_not_all_sent() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        p.presence(&mut b, 0, true, false);
        let start = Instant::now();
        b.lobby.next_presence = start + PRESENCE_EVERY;
        let mut all = vec![];
        for i in 0..50u8 {
            b.lobby.on_command(Command::SetColor(Color([i, 0, 0])));
            b.lobby.on_tick(Instant::now());
            all.extend(told(b.sent(0, &p)));
        }
        b.lobby.on_tick(Instant::now() + Duration::from_secs(1));
        all.extend(told(b.sent(0, &p)));
        let most = start.elapsed().as_millis() as usize / 500 + 2;
        assert!(all.len() <= most, "{}번 보냄", all.len());
        assert_eq!(
            all.last(),
            Some(&Some(Color([49, 0, 0]))),
            "마지막 색이 간다"
        );
    }

    #[tokio::test]
    async fn colors_of_friends_are_remembered() {
        let (mut p, q) = (Peer::new("가"), Peer::new("나나"));
        let mut b = Bench::with_friends(&[&p, &q]);
        p.color = Some(SKY);
        p.presence(&mut b, 0, true, false);
        let colors =
            |b: &mut Bench| -> Vec<_> { b.state().friends.iter().map(|f| f.color).collect() };
        assert_eq!(colors(&mut b), [Some(SKY), None]);
        // 꺼져 있어도, 앱을 다시 켜도 안다
        p.presence(&mut b, 0, false, false);
        assert_eq!(colors(&mut b), [Some(SKY), None]);
        let kept = b.lobby.profile.load_friends().unwrap();
        assert_eq!(kept.get(&p.key()).unwrap().color, Some(SKY));
        // 같은 색을 또 들었을 때는 파일을 건드리지 않는다
        let file = b.lobby.profile.dir().join("friends.json");
        std::fs::remove_file(&file).unwrap();
        p.presence(&mut b, 0, true, false);
        assert!(!file.exists());
        // 바꾸면 따라가고, 옛 앱으로 돌아가면 잊는다
        b.lobby.profile.save_friends(&kept).unwrap();
        p.color = Some(RED);
        p.presence(&mut b, 0, true, false);
        assert_eq!(colors(&mut b), [Some(RED), None]);
        p.color = None;
        p.presence(&mut b, 0, true, false);
        assert_eq!(colors(&mut b), [None, None]);
    }

    #[tokio::test]
    async fn friend_requests_carry_the_color_both_ways() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[]);
        p.color = Some(SKY);
        p.request(&mut b, 0);
        assert_eq!(b.state().requests[0].color, Some(SKY));
        p.color = Some(RED);
        p.request(&mut b, 0);
        assert_eq!(b.state().requests.len(), 1);
        assert_eq!(b.state().requests[0].color, Some(RED), "기다리는 사이 바꿈");
        b.lobby.on_command(Command::AnswerRequest(p.key(), true));
        assert_eq!(
            b.state().friends[0].color,
            Some(RED),
            "친구가 되자마자 안다"
        );

        let q = Peer::new("나나");
        b.lobby.on_command(Command::SetColor(SKY));
        b.lobby.on_command(Command::AddFriend(q.handle()));
        let (tag, keys) = (q.handle().tag, vec![q.key()]);
        b.quiet();
        b.lobby.on_conn_event(0, ConnEvent::Found { tag, keys });
        assert_eq!(told(b.sent(0, &q)), [Some(SKY)]);
    }

    #[tokio::test]
    async fn introduced_people_come_with_their_color() {
        let (mut p, mut q, mut by) = (Peer::new("가"), Peer::new("나나"), Peer::new("다"));
        let mut b = Bench::with_friends(&[&p, &q, &by]);
        q.color = Some(SKY);
        for who in [&mut p, &mut q] {
            who.presence(&mut b, 0, true, false);
        }
        b.in_call("방", &["가", "나나"]);
        let got = b.sent(0, &p);
        assert!(
            matches!(
                got[..],
                [LobbyBody::Introduce {
                    color: Some(SKY),
                    ..
                }]
            ),
            "{got:?}"
        );
        let mut stranger = Peer::new("라");
        stranger.color = Some(RED);
        let (key, nickname) = (stranger.key(), stranger.name.clone());
        let color = stranger.color;
        by.say(
            &mut b,
            0,
            LobbyBody::Introduce {
                key,
                nickname,
                color,
            },
        );
        assert_eq!(b.state().introductions[0].color, Some(RED));
    }

    // ── 통화 밖의 대화 ──

    fn talkers(b: &mut Bench) -> Vec<Vec<(PublicKey, bool)>> {
        b.lobby.publish_state();
        std::iter::from_fn(|| b.chats.try_recv().ok())
            .map(|i| match i {
                Input::Friends(list) => list,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn here(name: &str, online: bool, chat: bool) -> LobbyBody {
        LobbyBody::Presence {
            nickname: name.into(),
            online,
            reply: false,
            chat,
            color: None,
        }
    }

    #[tokio::test]
    async fn only_friends_whose_app_knows_chat_can_be_written_to_now() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        let conn = b.conn_id().unwrap();
        let key = p.key();
        b.lobby.on_chats(Output::Ready);
        b.sent(conn, &p);
        assert_eq!(talkers(&mut b), [[(key, false)]]);
        // 옛 앱은 켜져 있어도 말을 받을 수 없다
        p.say(&mut b, conn, here("가", true, false));
        assert_eq!(talkers(&mut b), Vec::<Vec<_>>::new());
        let state = b.state();
        assert_eq!(
            (state.friends[0].online, state.friends[0].chat),
            (true, false)
        );
        p.say(&mut b, conn, here("가", true, true));
        assert_eq!(talkers(&mut b), [[(key, true)]]);
        assert!(b.state().friends[0].chat);
        p.say(&mut b, conn, here("가", false, true));
        assert_eq!(talkers(&mut b), [[(key, false)]]);
        // 새 앱을 쓰다가 옛 앱으로 돌아갔다
        p.say(&mut b, conn, here("가", true, true));
        p.say(&mut b, conn, here("가", true, false));
        assert_eq!(talkers(&mut b), Vec::<Vec<_>>::new());
        b.lobby.block(key);
        assert_eq!(talkers(&mut b), [[]]);
    }

    #[tokio::test]
    async fn friends_hear_that_i_can_chat_only_after_the_history_is_open() {
        let p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        let conn = b.conn_id().unwrap();
        b.lobby.send_presence(p.key(), true, false);
        assert_eq!(b.sent(conn, &p), [here("나", true, false)]);
        b.lobby.on_chats(Output::Ready);
        assert_eq!(b.sent(conn, &p), [here("나", true, true)]);
        b.lobby.send_presence(p.key(), true, false);
        assert_eq!(b.sent(conn, &p), [here("나", true, true)]);
    }

    #[tokio::test]
    async fn nobody_can_be_written_to_until_my_history_is_open() {
        let mut p = Peer::new("가");
        let mut b = Bench::with_friends(&[&p]);
        let conn = b.conn_id().unwrap();
        p.say(&mut b, conn, here("가", true, true));
        // 내 기록을 못 열면 끝까지 이대로다. 그때는 통화 채팅을 써야 한다.
        assert!(!b.state().friends[0].chat);
        b.lobby.on_chats(Output::Ready);
        assert!(b.state().friends[0].chat, "열리면 바로 알린다");
        assert_eq!(talkers(&mut b).last().unwrap(), &[(p.key(), true)]);
    }

    #[tokio::test]
    async fn a_knock_is_passed_on_for_friends_only() {
        let (mut p, mut stranger) = (Peer::new("가"), Peer::new("나쁜 사람"));
        let mut b = Bench::with_friends(&[&p]);
        let conn = b.conn_id().unwrap();
        talkers(&mut b);
        let knock = || LobbyBody::Chat {
            room: "chat-1".into(),
        };
        stranger.say(&mut b, conn, knock());
        assert!(b.chats.try_recv().is_err());
        p.say(&mut b, conn, knock());
        assert!(
            matches!(b.chats.try_recv(), Ok(Input::Knock { from, room }) if from == p.key() && room == "chat-1")
        );
        b.lobby.on_chats(Output::Knock {
            to: p.key(),
            room: "chat-2".into(),
        });
        assert_eq!(
            b.sent(conn, &p),
            [LobbyBody::Chat {
                room: "chat-2".into()
            }]
        );
    }
}
