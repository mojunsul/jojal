//! 통화 밖의 일: 닉네임#태그, 친구 요청, 접속 상태, 전화 걸고 받기.
//!
//! 앱이 켜져 있는 동안 [`Lobby`] 하나가 뒤에서 돌며 시그널링 서버의 로비에 붙어 있는다.
//! UI는 [`LobbyHandle`]로 일을 시키고 [`LobbyEvent`]를 받아 보여 주기만 한다. 서버 주소, 방 이름,
//! 공개키는 여기서 알아서 다루므로 사용자가 만질 일이 없다.
//!
//! **서버:** 직접 넣은 서버와 같은 집에서 찾은 서버에 모두 붙는다. 붙을 곳이 하나도 없으면 이 앱이
//! 서버를 켠다([`crate::lan`]). 두 앱이 동시에 켜져 서버가 둘이 되어도, 모두가 모든 서버에 붙으므로
//! 서로 만난다. 어느 서버도 믿지 않는다: 메시지는 모두 신원 키로 서명된다.
//!
//! **친구 요청:** 닉네임#태그로 키를 찾고, 받은 키에서 태그를 다시 계산해 맞을 때만 요청을 보낸다.
//! 상대가 받아들여야 서로 추가된다. 그 뒤로는 저장한 공개키만 믿는다.
//!
//! **전화:** 거는 쪽이 아무도 모르는 임의의 방을 만들고, 방 이름을 서명해 친구에게만 보낸다.
//! 받으면 그 방에 들어간다. 방에서도 서로 친구인 사람만 연결된다([`crate::call`]).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use futures_util::{SinkExt, StreamExt};
use jojal_protocol::discovery::DEFAULT_PORT;
use jojal_protocol::handle::{clean_nickname, same_nickname};
use jojal_protocol::lobby::{LobbyBody, LobbyGuard, LobbySignal, RingAnswer};
use jojal_protocol::wire::{online_signing_bytes, ClientMessage, ServerMessage};
use jojal_protocol::{
    is_valid_room_name, Envelope, Handle, Identity, PublicKey, Tag, MAX_ROOM_PEERS,
    PROTOCOL_VERSION,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

use crate::lan::{discover, FoundServer, HostedServer};
use crate::profile::{Friends, Profile, SentRequest, Social};
use crate::signaling::{now_ms, open, random_hex, recv, Pacer, SEND_BURST, SEND_RATE};

/// 켜져 있다고 다시 알리는 간격.
const PRESENCE_EVERY: Duration = Duration::from_secs(20);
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
/// 같은 집에서 서버를 찾을 때 답을 기다리는 시간과 간격.
const DISCOVERY_WAIT: Duration = Duration::from_millis(700);
const DISCOVERY_EVERY: Duration = Duration::from_secs(15);
const DISCOVERY_RETRY: Duration = Duration::from_secs(1);
/// 같은 집에서 찾아 저절로 붙는 서버 수. 누군가 가짜 서버를 계속 늘려도 접속이 끝없이 늘지 않게 한다.
const MAX_LAN_CONNS: usize = 8;
/// 서버가 이만큼 아무 말이 없으면 끊긴 것으로 본다 (서버는 20초마다 ping을 보낸다).
const SERVER_SILENCE: Duration = Duration::from_secs(50);

/// 로비를 시작할 때 정하는 것.
#[derive(Debug, Clone)]
pub struct LobbyOptions {
    /// 닉네임을 아직 정하지 않았을 때 임시로 쓸 이름
    pub default_nickname: String,
    /// 이 앱이 서버가 될 때 들을 주소
    pub listen: SocketAddr,
    /// 같은 집에서 서버를 찾을 때 쓰는 UDP 포트
    pub discovery_port: u16,
}

impl Default for LobbyOptions {
    fn default() -> Self {
        Self {
            default_nickname: String::new(),
            listen: SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_PORT)),
            discovery_port: DEFAULT_PORT,
        }
    }
}

/// 친구 한 명의 상태.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendStatus {
    /// 내가 붙인 이름
    pub name: String,
    pub key: PublicKey,
    pub tag: Tag,
    /// 친구 앱이 켜져 있고 서로 닿는 서버. 전화를 걸 때 이 서버의 방을 쓴다.
    pub server: Option<String>,
}

/// 받은 친구 요청이나, 통화 중인 친구가 소개한 사람.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub key: PublicKey,
    pub handle: Handle,
    /// 소개한 친구 이름 (친구 요청이면 `None`)
    pub introduced_by: Option<String>,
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
    pub friends: Vec<FriendStatus>,
    pub requests: Vec<Person>,
    pub introductions: Vec<Person>,
    pub sent: Vec<SentStatus>,
    /// 차단한 사람 이름
    pub blocked: Vec<String>,
    /// 붙어 있는 서버 주소
    pub connected: Vec<String>,
    /// 직접 넣은 서버
    pub servers: Vec<String>,
    pub lan: bool,
    /// 이 앱이 서버 역할을 하고 있는지
    pub hosting: bool,
}

/// 걸려 온 전화.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingCall {
    pub call: String,
    pub name: String,
    pub key: PublicKey,
    /// 거는 사람 말고 이미 통화 중인 사람 수
    pub others: u32,
    pub server: String,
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
    /// 친구가 지금 통화하는 서버에 붙어 있지 않음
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
    /// 사용자에게 보여 줄 안내
    Notice(String),
}

/// 지금 통화 중인 곳.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallPlace {
    pub server: String,
    pub room: String,
    /// 연결된 친구 이름
    pub members: Vec<String>,
}

#[derive(Debug)]
enum Command {
    SetNickname(String),
    SetServers(Vec<String>),
    SetLan(bool),
    AddFriend(Handle),
    AddFriendKey(String, PublicKey),
    CancelRequest(Handle),
    AnswerRequest(PublicKey, bool),
    AnswerIntroduction(PublicKey, bool),
    RemoveFriend(String),
    BlockKey(PublicKey),
    Unblock(String),
    Ring { name: String },
    AnswerCall { call: String, accept: bool },
    SetCall(Option<CallPlace>),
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

    /// 직접 쓰는 서버 목록을 정한다 (서버 PC 등). `192.168.0.10`처럼 주소만 넣어도 된다.
    pub fn set_servers(&self, servers: &[String]) -> Result<()> {
        let list = servers
            .iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| normalize_server(s))
            .collect::<Result<Vec<_>>>()?;
        self.send(Command::SetServers(list));
        Ok(())
    }

    /// 같은 집에서 서버를 찾고, 없으면 이 앱이 서버가 될지 정한다.
    pub fn set_lan(&self, on: bool) {
        self.send(Command::SetLan(on));
    }

    /// `닉네임#태그`로 친구 요청을 보낸다. 상대 앱이 꺼져 있으면 켜질 때까지 기다렸다가 보낸다.
    pub fn add_friend(&self, handle: &str) -> Result<()> {
        self.send(Command::AddFriend(handle.parse()?));
        Ok(())
    }

    /// 공개키로 바로 친구에 넣는다 (CLI를 쓰는 친구 등). 상대도 나를 넣어야 연결된다.
    pub fn add_friend_key(&self, name: &str, key: &str) -> Result<()> {
        let key = key
            .parse()
            .map_err(|_| anyhow!("공개키 형식이 틀렸어요. 43자를 그대로 넣어 주세요"))?;
        self.send(Command::AddFriendKey(name.trim().to_owned(), key));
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

/// 사용자가 넣은 서버 주소를 `ws://호스트:포트`나 `wss://도메인`으로 다듬는다.
///
/// `jojal.example.com`처럼 공개 도메인만 넣으면 인터넷에 연 서버로 보고 `wss://`로 읽는다.
/// IP 주소, 집 안이나 Tailscale에서 쓰는 이름, 포트를 붙인 주소는 `ws://`로 읽는다.
pub fn normalize_server(s: &str) -> Result<String> {
    let s = s.trim();
    let (scheme, rest) = match s.split_once("://") {
        Some((scheme @ ("ws" | "wss"), rest)) => (scheme, rest),
        Some(_) => {
            bail!("서버 주소는 ws://나 wss://로 시작해야 해요 (예: wss://jojal.example.com)")
        }
        None if is_public_domain(s.trim_end_matches('/')) => ("wss", s),
        None => ("ws", s),
    };
    let rest = rest.trim_end_matches('/');
    let ok = !rest.is_empty()
        && rest.len() <= 200
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']' | '/'));
    if !ok {
        bail!("서버 주소를 읽을 수 없어요 (예: 192.168.0.10, jojal.example.com)");
    }
    let has_port = rest
        .rsplit(']')
        .next()
        .is_some_and(|tail| tail.contains(':'));
    // 호스트 이름은 대소문자를 가리지 않는다. 같은 서버가 두 주소로 보이지 않게 맞춘다.
    let rest = match rest.split_once('/') {
        Some((host, path)) => format!("{}/{path}", host.to_ascii_lowercase()),
        None => rest.to_ascii_lowercase(),
    };
    Ok(if scheme == "ws" && !has_port && !rest.contains('/') {
        format!("ws://{rest}:{DEFAULT_PORT}")
    } else {
        format!("{scheme}://{rest}")
    })
}

/// 인터넷에서 쓰는 도메인 이름인지. 집 안에서만 통하는 이름과 IP 주소는 아니다.
fn is_public_domain(host: &str) -> bool {
    const HOME_ONLY: [&str; 7] = [
        ".local",
        ".lan",
        ".home",
        ".home.arpa",
        ".internal",
        ".localdomain",
        ".ts.net", // Tailscale MagicDNS
    ];
    let host = host.to_ascii_lowercase();
    let is_name = host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    // 맨 끝이 숫자면 IPv4 주소다.
    let has_domain = host
        .rsplit_once('.')
        .is_some_and(|(_, last)| last.starts_with(|c: char| c.is_ascii_alphabetic()));
    is_name && has_domain && !HOME_ONLY.iter().any(|end| host.ends_with(end))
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
    let me = identity.public_key();
    let friends = profile.load_friends()?;
    let lobby = Lobby {
        me,
        my_tag: Tag::of(&me),
        identity,
        social: profile.load_social(),
        friends,
        profile,
        options,
        tags: HashMap::new(),
        host: None,
        conns: BTreeMap::new(),
        next_conn: 0,
        retry: HashMap::new(),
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
        next_discovery: Instant::now(),
        empty_discoveries: 0,
        host_failures: 0,
        last_state: None,
        events: ev_tx,
    };
    tokio::spawn(lobby.run(cmd_rx, conn_rx));
    Ok((LobbyHandle { commands: cmd_tx }, ev_rx))
}

/// 서버 접속 하나.
struct Conn {
    url: String,
    /// 직접 넣은 서버인지 (끊기면 계속 다시 붙는다)
    manual: bool,
    /// 로비에 들어갔으면 서버가 알려 준 값
    server: Option<String>,
    out: mpsc::UnboundedSender<ClientMessage>,
    task: JoinHandle<()>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.task.abort();
    }
}

enum ConnEvent {
    Up { server: String },
    Relay { from: PublicKey, envelope: Envelope },
    Found { tag: Tag, keys: Vec<PublicKey> },
    Down { reason: String },
}

/// 내가 걸고 있는 전화.
struct Ringing {
    call: String,
    key: PublicKey,
    conn: u64,
    started: Instant,
    next: Instant,
}

/// 걸려 온 전화.
struct Incoming {
    info: IncomingCall,
    conn: u64,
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
    host: Option<HostedServer>,
    conns: BTreeMap<u64, Conn>,
    next_conn: u64,
    /// 직접 넣은 서버에 다시 붙을 시각과 연달아 실패한 횟수
    retry: HashMap<String, (Instant, u32)>,
    conn_tx: mpsc::UnboundedSender<(u64, ConnEvent)>,
    session: String,
    seq: u64,
    guard: LobbyGuard,
    strangers: Pacer,
    /// 친구 소식을 마지막으로 들은 시각 (접속별)
    seen: HashMap<PublicKey, HashMap<u64, Instant>>,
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
    next_discovery: Instant,
    /// 연달아 아무 서버도 찾지 못한 횟수
    empty_discoveries: u32,
    /// 앱 안에서 서버를 켜지 못한 횟수
    host_failures: u32,
    last_state: Option<LobbyState>,
    events: mpsc::UnboundedSender<LobbyEvent>,
}

impl Lobby {
    async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        mut conn_events: mpsc::UnboundedReceiver<(u64, ConnEvent)>,
    ) {
        let (found_tx, mut found_rx) = mpsc::unbounded_channel::<Vec<FoundServer>>();
        let mut discovering = false;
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
                Some(found) = found_rx.recv() => {
                    discovering = false;
                    self.on_discovered(found).await;
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    if self.social.lan && !discovering && now >= self.next_discovery {
                        discovering = true;
                        let (tx, port) = (found_tx.clone(), self.options.discovery_port);
                        tokio::spawn(async move {
                            let _ = tx.send(discover(port, DISCOVERY_WAIT).await);
                        });
                    }
                    self.on_tick(now);
                }
            }
        }
        // 켜져 있는 친구들에게 꺼진다고 알린다.
        self.stop_ringing();
        for key in self.online_friends() {
            self.send_presence(key, false, false, None);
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
            friends: friends
                .into_iter()
                .map(|f| FriendStatus {
                    tag: self.tag(f.key),
                    server: self
                        .reachable(&f.key)
                        .and_then(|c| self.conns.get(&c))
                        .map(|c| c.url.clone()),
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
            connected: self
                .conns
                .values()
                .filter(|c| c.server.is_some())
                .map(|c| c.url.clone())
                .collect(),
            servers: self.social.servers.clone(),
            lan: self.social.lan,
            hosting: self.host.is_some(),
        };
        if self.last_state.as_ref() != Some(&state) {
            self.last_state = Some(state.clone());
            self.emit(LobbyEvent::State(Box::new(state)));
        }
    }

    // ── 저장 ──

    fn save_social(&self) {
        if let Err(e) = self.profile.save_social(&self.social) {
            self.notice(format!("설정을 저장하지 못했어요: {e:#}"));
        }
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

    fn connect(&mut self, url: String, manual: bool) {
        if self.conns.values().any(|c| c.url == url) {
            return;
        }
        let id = self.next_conn;
        self.next_conn += 1;
        let (out, out_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_conn(
            id,
            url.clone(),
            self.identity.clone(),
            self.nickname(),
            out_rx,
            self.conn_tx.clone(),
        ));
        self.conns.insert(
            id,
            Conn {
                url,
                manual,
                server: None,
                out,
                task,
            },
        );
    }

    fn drop_conn(&mut self, id: u64) {
        self.conns.remove(&id);
        for seen in self.seen.values_mut() {
            seen.remove(&id);
        }
    }

    fn any_up(&self) -> bool {
        self.conns.values().any(|c| c.server.is_some())
    }

    async fn on_discovered(&mut self, found: Vec<FoundServer>) {
        if !self.social.lan {
            return;
        }
        for f in found {
            // 이미 다른 주소로 붙어 있는 서버(내가 켠 것 포함)는 건너뛴다.
            let known = self
                .conns
                .values()
                .any(|c| c.server.as_deref() == Some(&f.id) || c.url == f.url)
                || self.host.as_ref().is_some_and(|h| h.id == f.id);
            let lan_conns = self.conns.values().filter(|c| !c.manual).count();
            if !known && lan_conns < MAX_LAN_CONNS {
                self.connect(f.url, false);
            }
        }
        if !self.conns.values().any(|c| !c.manual || c.server.is_some()) {
            self.empty_discoveries += 1;
            // 직접 넣은 서버가 있으면 거기에 붙을 시간을 조금 더 준다.
            let patience = if self.social.servers.is_empty() { 1 } else { 4 };
            if self.host.is_none() && self.empty_discoveries >= patience {
                self.start_host().await;
            }
        } else {
            self.empty_discoveries = 0;
        }
        if let Some(h) = &self.host {
            let url = h.local_url();
            self.connect(url, false);
        }
        self.next_discovery = Instant::now()
            + if self.any_up() {
                DISCOVERY_EVERY
            } else {
                DISCOVERY_RETRY
            };
    }

    async fn start_host(&mut self) {
        match HostedServer::start(self.options.listen, self.options.discovery_port).await {
            Ok(h) => {
                log::info!("같은 집에 서버가 없어 이 앱이 서버를 켬 (포트 {})", h.port);
                self.host_failures = 0;
                self.host = Some(h);
            }
            Err(e) => {
                log::warn!("앱 안에서 서버를 켜지 못함: {e:#}");
                // 옆 앱이 한발 먼저 켰으면 곧 그 서버를 찾는다. 계속 안 될 때만 알린다.
                self.host_failures += 1;
                if self.host_failures == 3 {
                    self.notice(format!("친구와 이어 줄 서버를 켜지 못했어요: {e:#}"));
                }
            }
        }
    }

    fn on_conn_event(&mut self, id: u64, ev: ConnEvent) {
        if !self.conns.contains_key(&id) {
            return;
        }
        match ev {
            ConnEvent::Up { server } => {
                // 같은 서버에 다른 주소로 이미 붙어 있으면 하나만 남긴다 (직접 넣은 쪽을 남긴다).
                let twin = self
                    .conns
                    .iter()
                    .find(|(other, c)| **other != id && c.server.as_ref() == Some(&server))
                    .map(|(other, c)| (*other, c.manual));
                let manual = self.conns[&id].manual;
                match twin {
                    Some((_, true)) => return self.drop_conn(id),
                    Some((_, false)) if !manual => return self.drop_conn(id),
                    Some((other, false)) => self.drop_conn(other),
                    None => {}
                }
                if let Some(c) = self.conns.get_mut(&id) {
                    log::info!("로비에 붙음: {}", c.url);
                    self.retry.remove(&c.url);
                    c.server = Some(server);
                }
                for key in self.friend_keys() {
                    self.send_presence(key, true, true, Some(id));
                }
                self.next_requests = Instant::now();
            }
            ConnEvent::Down { reason } => {
                let c = &self.conns[&id];
                log::info!("로비 접속 끊김 ({}): {reason}", c.url);
                if c.manual {
                    let fails = self.retry.get(&c.url).map_or(0, |(_, n)| *n);
                    let wait = Duration::from_secs((2u64 << fails.min(4)).min(30));
                    self.retry
                        .insert(c.url.clone(), (Instant::now() + wait, fails + 1));
                }
                self.drop_conn(id);
                self.next_discovery = Instant::now();
            }
            ConnEvent::Relay { from, envelope } => self.on_relay(id, from, &envelope),
            ConnEvent::Found { tag, keys } => self.on_found(tag, keys),
        }
    }

    // ── 보내기 ──

    /// 서명해서 보낸다. `via`가 없으면 붙어 있는 모든 서버로 보낸다 (받는 쪽이 겹친 것을 버린다).
    fn send(&mut self, to: PublicKey, body: LobbyBody, via: Option<u64>) {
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
        for (id, c) in &self.conns {
            if c.server.is_some() && via.is_none_or(|v| v == *id) {
                let _ = c.out.send(ClientMessage::Relay {
                    to,
                    envelope: envelope.clone(),
                });
            }
        }
    }

    fn send_presence(&mut self, to: PublicKey, online: bool, reply: bool, via: Option<u64>) {
        let nickname = self.nickname();
        self.send(
            to,
            LobbyBody::Presence {
                nickname,
                online,
                reply,
            },
            via,
        );
    }

    fn friend_keys(&self) -> Vec<PublicKey> {
        self.friends.friends.iter().map(|f| f.key).collect()
    }

    /// 친구와 서로 닿는 접속. 직접 넣은 서버(오래 켜져 있는 쪽)를 먼저 고른다.
    fn reachable(&self, key: &PublicKey) -> Option<u64> {
        let now = Instant::now();
        self.seen
            .get(key)?
            .iter()
            .filter(|(_, at)| now.duration_since(**at) < PRESENCE_TIMEOUT)
            .filter_map(|(id, _)| self.conns.get(id).map(|c| (!c.manual, *id)))
            .min()
            .map(|(_, id)| id)
    }

    fn online_friends(&self) -> Vec<PublicKey> {
        self.friend_keys()
            .into_iter()
            .filter(|k| self.reachable(k).is_some())
            .collect()
    }

    // ── 시간이 지나면 하는 일 ──

    fn on_tick(&mut self, now: Instant) {
        // 직접 넣은 서버에 다시 붙기
        for url in self.social.servers.clone() {
            if self.retry.get(&url).is_none_or(|(at, _)| now >= *at) {
                self.connect(url, true);
            }
        }
        if now >= self.next_presence {
            self.next_presence = now + PRESENCE_EVERY;
            // 터미널(`jojal`)에서 차단하거나 키를 폐기했을 수 있으므로 친구 목록을 다시 읽는다.
            if let Ok(friends) = self.profile.load_friends() {
                self.friends = friends;
            }
            for key in self.friend_keys() {
                // 아직 모르는 친구에게는 답을 달라고 한다.
                let reply = self.reachable(&key).is_none();
                self.send_presence(key, true, reply, None);
            }
        }
        if now >= self.next_requests && self.any_up() {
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
                },
                None,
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
            for c in self.conns.values().filter(|c| c.server.is_some()) {
                let _ = c.out.send(ClientMessage::Find {
                    nickname: h.nickname.clone(),
                    tag: h.tag,
                });
            }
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
                // 우연히 겹칠 확률은 10억 분의 1쯤이라, 누군가 일부러 만든 키일 수 있다.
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
                self.send_presence(key, true, true, None);
            }
            Err(e) => self.notice(format!("친구를 추가하지 못했어요: {e:#}")),
        }
    }

    fn accept_request(&mut self, key: PublicKey, handle: &Handle) {
        self.become_friends(key, handle);
        let nickname = self.nickname();
        self.send(key, LobbyBody::FriendAccept { nickname }, None);
    }

    fn on_friend_request(&mut self, conn: u64, from: PublicKey, nickname: &str) {
        if self.friends.contains(&from) {
            // 상대가 내 답을 못 받았거나 나를 지웠다가 다시 추가하는 중.
            let nickname = self.nickname();
            self.send(from, LobbyBody::FriendAccept { nickname }, Some(conn));
            return;
        }
        if self.social.declined.contains(&from) || self.requests.iter().any(|r| r.key == from) {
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
        };
        self.requests.push(person.clone());
        self.emit(LobbyEvent::Request(person));
    }

    // ── 받은 메시지 ──

    fn on_relay(&mut self, conn: u64, from: PublicKey, envelope: &Envelope) {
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
            // 겹쳐 온 메시지라도 이 서버로 닿는다는 뜻이므로 먼저 적어 둔다.
            self.seen
                .entry(from)
                .or_default()
                .insert(conn, Instant::now());
        }
        if !self.guard.is_new(&signal) {
            return;
        }
        match signal.body {
            LobbyBody::FriendRequest { nickname } => self.on_friend_request(conn, from, &nickname),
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
            } => {
                if let Ok(n) = clean_nickname(&nickname) {
                    self.nicknames.insert(from, n);
                }
                if !online {
                    self.seen.remove(&from);
                } else if reply {
                    self.send_presence(from, true, false, Some(conn));
                }
            }
            LobbyBody::Ring {
                call, room, others, ..
            } => self.on_ring(conn, from, call, room, others),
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
            LobbyBody::Introduce { key, nickname } => self.on_introduce(from, key, &nickname),
        }
    }

    // ── 전화 ──

    fn on_ring(&mut self, conn: u64, from: PublicKey, call: String, room: String, others: u32) {
        if call.len() > 64 || !is_valid_room_name(&room) {
            return;
        }
        if let Some((_, answer)) = self.answered.iter().find(|(c, _)| *c == call) {
            // 답이 사라졌을 수 있으니 같은 답을 다시 보낸다.
            let answer = *answer;
            self.send(from, LobbyBody::RingReply { call, answer }, Some(conn));
            return;
        }
        if let Some(i) = self.incoming.iter_mut().find(|i| i.info.call == call) {
            i.heard = Instant::now();
            return;
        }
        let Some(server) = self.conns.get(&conn).map(|c| c.url.clone()) else {
            return;
        };
        let info = IncomingCall {
            call: call.clone(),
            name: self.friends.display_name(&from),
            key: from,
            others: others.min(MAX_ROOM_PEERS as u32),
            server,
            room,
        };
        if let Some(place) = &self.place {
            if place.room == info.room {
                self.reply_ring(conn, from, call, RingAnswer::Accepted);
            } else if place.members.is_empty() && self.ringing.iter().any(|r| r.key == from) {
                // 서로 동시에 전화를 걸었다. 키가 작은 쪽의 방으로 모인다.
                if self.me > from {
                    self.reply_ring(conn, from, call, RingAnswer::Accepted);
                    self.emit(LobbyEvent::JoinInstead(info));
                }
            } else {
                self.reply_ring(conn, from, call, RingAnswer::Busy);
                if !self.rings_too_often(from) {
                    self.emit(LobbyEvent::MissedWhileBusy { name: info.name });
                }
            }
            return;
        }
        if self.rings_too_often(from) {
            self.reply_ring(conn, from, call, RingAnswer::Declined);
            return;
        }
        self.incoming.push(Incoming {
            info: info.clone(),
            conn,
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

    fn reply_ring(&mut self, conn: u64, to: PublicKey, call: String, answer: RingAnswer) {
        if self.answered.len() >= 32 {
            self.answered.pop_front();
        }
        self.answered.push_back((call.clone(), answer));
        self.send(to, LobbyBody::RingReply { call, answer }, Some(conn));
    }

    fn ring(&mut self, name: &str) {
        let Some(key) = self
            .friends
            .friends
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.key)
        else {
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
        if self.reachable(&key).is_none() {
            return self.emit(result(RingResult::Offline));
        }
        if place.members.is_empty() {
            // 통화를 준비하는 사이에 그 친구의 전화가 먼저 와 있었으면 한 방으로 모인다.
            if let Some(pos) = self.incoming.iter().position(|i| i.info.key == key) {
                let i = self.incoming.remove(pos);
                if self.me > key {
                    self.reply_ring(i.conn, key, i.info.call.clone(), RingAnswer::Accepted);
                    return self.emit(LobbyEvent::JoinInstead(i.info));
                }
                // 키가 작은 쪽이면 그대로 건다. 상대가 이 방으로 온다.
            }
        }
        // 방이 있는 서버로 불러야 그 방에 들어올 수 있다.
        let conn = self
            .conns
            .iter()
            .find(|(_, c)| c.url == place.server)
            .map(|(id, _)| *id);
        let Some(conn) =
            conn.filter(|c| self.seen.get(&key).is_some_and(|seen| seen.contains_key(c)))
        else {
            return self.emit(result(RingResult::Unreachable));
        };
        let Ok(call) = random_hex() else { return };
        let now = Instant::now();
        self.ringing.push(Ringing {
            call,
            key,
            conn,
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
                Some(r.conn),
            );
        }
        self.ringing = kept;
        for r in expired {
            self.send(r.key, LobbyBody::RingCancel { call: r.call }, Some(r.conn));
            self.emit(LobbyEvent::Ring {
                name: self.friends.display_name(&r.key),
                result: RingResult::NoAnswer,
            });
        }
    }

    fn stop_ringing(&mut self) {
        for r in std::mem::take(&mut self.ringing) {
            self.send(r.key, LobbyBody::RingCancel { call: r.call }, Some(r.conn));
        }
    }

    fn set_call(&mut self, place: Option<CallPlace>) {
        let same_room = matches!((&self.place, &place), (Some(a), Some(b)) if a.room == b.room);
        if !same_room {
            self.stop_ringing();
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
                        },
                        None,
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

    fn on_introduce(&mut self, by: PublicKey, key: PublicKey, nickname: &str) {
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
                let conns: Vec<(u64, String, bool)> = self
                    .conns
                    .iter()
                    .map(|(id, c)| (*id, c.url.clone(), c.manual))
                    .collect();
                for (id, url, manual) in conns {
                    self.drop_conn(id);
                    self.connect(url, manual);
                }
            }
            Command::SetServers(servers) => {
                let gone: Vec<u64> = self
                    .conns
                    .iter()
                    .filter(|(_, c)| c.manual && !servers.contains(&c.url))
                    .map(|(id, _)| *id)
                    .collect();
                for id in gone {
                    self.drop_conn(id);
                }
                self.retry.clear();
                for c in self.conns.values_mut() {
                    c.manual |= servers.contains(&c.url);
                }
                self.social.servers = servers;
                self.save_social();
                self.next_discovery = Instant::now();
            }
            Command::SetLan(on) => {
                self.social.lan = on;
                self.save_social();
                self.next_discovery = Instant::now();
                self.empty_discoveries = 0;
                if !on {
                    self.host = None;
                    let lan: Vec<u64> = self
                        .conns
                        .iter()
                        .filter(|(_, c)| !c.manual)
                        .map(|(id, _)| *id)
                        .collect();
                    for id in lan {
                        self.drop_conn(id);
                    }
                }
            }
            Command::AddFriend(handle) => self.add_friend(handle),
            Command::AddFriendKey(name, key) => {
                if key == self.me {
                    return self.notice("내 공개키는 친구로 추가할 수 없어요");
                }
                match self.edit_friends(|f| f.add(&name, key)) {
                    Ok(()) => {
                        self.emit(LobbyEvent::FriendAdded { name, key });
                        self.send_presence(key, true, true, None);
                    }
                    Err(e) => self.notice(format!("친구를 추가하지 못했어요: {e:#}")),
                }
            }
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
                self.reply_ring(i.conn, i.info.key, call, answer);
            }
            Command::SetCall(place) => self.set_call(place),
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
        self.social.sent.retain(|s| s.key != Some(key));
        self.save_social();
        // 꺼진 것처럼 보이게 한다.
        self.send_presence(key, false, false, None);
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
        ServerMessage::Online { server } => {
            let _ = events.send((id, ConnEvent::Up { server }));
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
    fn server_addresses() {
        let ok = |s: &str| normalize_server(s).unwrap();
        assert_eq!(ok(" 192.168.0.10 "), "ws://192.168.0.10:8787");
        assert_eq!(ok("192.168.0.10:9000/"), "ws://192.168.0.10:9000");
        assert_eq!(ok("ws://home.example.com:1"), "ws://home.example.com:1");
        assert_eq!(ok("wss://home.example.com"), "wss://home.example.com");
        assert_eq!(ok("[::1]"), "ws://[::1]:8787");
        for bad in ["", "http://a", "a b", "ws://"] {
            assert!(normalize_server(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_bare_public_domain_means_wss() {
        let ok = |s: &str| normalize_server(s).unwrap();
        // 도메인만 넣으면 인터넷에 연 서버로 보고 암호화해서 붙는다.
        assert_eq!(ok("jojal.example.com"), "wss://jojal.example.com");
        assert_eq!(ok(" Jojal.Example.com/ "), "wss://jojal.example.com");
        // 집 안과 Tailscale에서 쓰는 이름, IP, 포트를 붙인 주소는 전처럼 읽는다.
        for (typed, url) in [
            ("server.local", "ws://server.local:8787"),
            ("server.lan", "ws://server.lan:8787"),
            ("server.home.arpa", "ws://server.home.arpa:8787"),
            ("server.internal", "ws://server.internal:8787"),
            ("server.tail1234.ts.net", "ws://server.tail1234.ts.net:8787"),
            ("server", "ws://server:8787"),
            ("100.101.102.103", "ws://100.101.102.103:8787"),
            ("[fd7a:115c:a1e0::1]", "ws://[fd7a:115c:a1e0::1]:8787"),
            ("jojal.example.com:8787", "ws://jojal.example.com:8787"),
            ("ws://jojal.example.com", "ws://jojal.example.com:8787"),
            ("wss://jojal.example.com", "wss://jojal.example.com"),
        ] {
            assert_eq!(ok(typed), url, "{typed}");
        }
    }

    #[test]
    fn rooms_are_valid_and_unique() {
        let (a, b) = (new_room().unwrap(), new_room().unwrap());
        assert!(is_valid_room_name(&a));
        assert_ne!(a, b);
    }
}
