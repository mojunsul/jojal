//! Jojal 시그널링 서버.
//!
//! 하는 일은 세 가지뿐이다.
//! 1. 같은 방에 누가 있는지 알려준다.
//! 2. 피어끼리 주고받는 서명된 봉투(SDP, ICE 후보)를 받는 사람에게 그대로 전달한다.
//! 3. 로비: 켜져 있는 앱들이 붙어 있는 곳. 닉네임#태그로 사람을 찾아 주고, 친구 요청과 전화가 든
//!    서명된 봉투를 전달한다. 접속 목록은 메모리에만 있고, 닉네임 장부를 저장하지 않는다
//!    (태그가 공개키에서 계산되므로 저장할 것이 없다).
//!
//! 통화 음성은 서버를 거치지 않는다. 봉투는 보낸 사람이 서명했기 때문에 서버가 내용을 바꾸면
//! 받는 쪽에서 바로 알아챈다. 그래서 서버가 해킹당해도 통화를 가로챌 수는 없고,
//! 서버가 아는 것은 "어느 공개키가 어느 방에 언제 들어왔는지"와 "누가 누구에게 언제 요청이나
//! 전화를 보냈는지"뿐이다.
//!
//! 집 서버 PC에서 가볍게 돌리도록 접속 수, 메시지 크기, 메시지 속도에 상한을 둔다.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use jojal_protocol::discovery::{Answer, QUERY};
use jojal_protocol::handle::{clean_nickname, same_nickname};
use jojal_protocol::identity::random_bytes;
use jojal_protocol::lobby::MAX_LOBBY_BYTES;
use jojal_protocol::wire::{
    join_signing_bytes, online_signing_bytes, ClientMessage, ErrorCode, ServerMessage,
};
use jojal_protocol::{
    is_valid_room_name, PublicKey, Revocation, Tag, MAX_MESSAGE_BYTES, MAX_ROOM_PEERS,
    PROTOCOL_VERSION,
};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

/// 서버 설정.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// 동시에 받을 최대 접속 수
    pub max_connections: usize,
    /// 접속 후 입장(Join)까지 기다리는 시간
    pub join_timeout: Duration,
    /// 아무 메시지도 없을 때 끊기까지의 시간 (ping 응답도 메시지로 친다)
    pub idle_timeout: Duration,
    /// 서버가 ping을 보내는 간격
    pub ping_interval: Duration,
    /// 접속 하나가 초당 보낼 수 있는 메시지 수
    pub messages_per_second: f64,
    /// 순간적으로 몰려도 되는 메시지 수 (ICE 후보는 한꺼번에 나온다)
    pub message_burst: f64,
    /// 폐기된 키 목록 파일 (폐기 증명서 한 줄에 하나). 있으면 시작할 때 읽고, 새 폐기를 덧붙인다.
    pub revoked_file: Option<PathBuf>,
    /// 집 안 주소(사설, 링크 로컬, 이 컴퓨터)에서 온 접속만 받는다. 앱이 대신 켜는 서버가 쓴다.
    pub local_only: bool,
    /// 이 서버를 가리키는 임의 값. 앱이 여러 주소로 같은 서버에 두 번 붙지 않게 한다.
    pub server_id: String,
}

/// 로비에서 한 키가 동시에 붙을 수 있는 접속 수.
/// 네트워크가 끊겼다 다시 붙으면 옛 접속이 잠깐 남으므로 하나보다 넉넉히 둔다.
const MAX_CONNS_PER_KEY: usize = 4;
/// 찾기 결과로 돌려줄 최대 키 수.
const MAX_FOUND: usize = 8;
/// 찾기 속도 제한 (초당, 몰아서). 태그를 훑어 사람을 찾아내지 못하게 한다.
const FIND_RATE: f64 = 0.5;
const FIND_BURST: f64 = 10.0;

fn random_id() -> String {
    // 난수를 못 얻는 일은 사실상 없지만, 그때도 서버는 떠야 하므로 빈 값으로 둔다.
    random_bytes::<16>()
        .map(|b| URL_SAFE_NO_PAD.encode(b))
        .unwrap_or_default()
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            max_connections: 256,
            join_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(60),
            ping_interval: Duration::from_secs(20),
            messages_per_second: 20.0,
            message_burst: 100.0,
            revoked_file: None,
            local_only: false,
            server_id: random_id(),
        }
    }
}

/// 방에 있는 피어 한 명.
struct Member {
    conn_id: u64,
    /// 들어온 순서 (작을수록 먼저). 방장은 가장 먼저 들어온 사람이다.
    joined: u64,
    tx: mpsc::Sender<ServerMessage>,
}

/// 로비에 붙어 있는 사람.
struct Online {
    nickname: String,
    tag: Tag,
    /// (접속 번호, 보낼 통로). 보통 하나.
    conns: Vec<(u64, mpsc::Sender<ServerMessage>)>,
}

#[derive(Default)]
struct State {
    lobby: HashMap<PublicKey, Online>,
    rooms: HashMap<String, HashMap<PublicKey, Member>>,
    /// 다음 입장 순번
    next_join: u64,
    /// 폐기된 키 (들어오지 못함)
    revoked: HashSet<PublicKey>,
}

struct Shared {
    config: ServerConfig,
    state: Mutex<State>,
    connections: AtomicUsize,
    next_conn_id: AtomicU64,
}

/// 이미 열어 둔 `listener`로 서버를 돌린다. 오류가 나지 않는 한 끝나지 않는다.
/// 이 작업을 취소하면 붙어 있던 접속도 모두 끊긴다.
pub async fn serve(listener: TcpListener, config: ServerConfig) -> std::io::Result<()> {
    let mut state = State::default();
    if let Some(path) = &config.revoked_file {
        state.revoked = load_revoked(path)?;
        log::info!(
            "폐기된 키 {}개를 읽음 ({})",
            state.revoked.len(),
            path.display()
        );
    }
    let shared = Arc::new(Shared {
        config,
        state: Mutex::new(state),
        connections: AtomicUsize::new(0),
        next_conn_id: AtomicU64::new(1),
    });
    let mut connections = JoinSet::new();
    loop {
        let (stream, addr) = listener.accept().await?;
        // 끝난 접속을 치운다.
        while connections.try_join_next().is_some() {}
        if shared.config.local_only && !is_local_network(&addr.ip()) {
            log::warn!("{addr}: 집 밖에서 온 접속이라 받지 않음");
            continue;
        }
        let shared = shared.clone();
        let current = shared.connections.fetch_add(1, Ordering::SeqCst);
        connections.spawn(async move {
            let _guard = ConnectionGuard(shared.clone());
            if current >= shared.config.max_connections {
                log::warn!(
                    "{addr}: 접속 수 상한({})에 걸림",
                    shared.config.max_connections
                );
                reject_full(stream).await;
                return;
            }
            if let Err(e) = handle_connection(shared.clone(), stream, addr).await {
                log::debug!("{addr}: 연결 종료 ({e})");
            }
        });
    }
}

/// 같은 네트워크에서 서버를 찾는 질문에 답한다 (UDP). 오류가 나지 않는 한 끝나지 않는다.
///
/// 집 안 주소에서 온 질문에만 답한다. 인터넷에 열린 서버가 스캔에 걸리거나 남을 공격하는 데
/// 쓰이지 않게 하려는 것이다.
pub async fn answer_discovery(socket: UdpSocket, port: u16, server_id: String) {
    let answer = Answer::new(port, server_id).to_bytes();
    let mut buf = [0u8; 256];
    loop {
        match socket.recv_from(&mut buf).await {
            Ok((n, from)) if &buf[..n] == QUERY.as_slice() && is_local_network(&from.ip()) => {
                let _ = socket.send_to(&answer, from).await;
            }
            Ok(_) => {}
            Err(e) => {
                // Windows는 앞서 보낸 답이 닿지 않으면 다음 받기에서 오류를 낸다. 계속 받으면 된다.
                log::debug!("찾기 질문 받기 오류: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

/// 같은 집(같은 네트워크)에서 쓰는 주소인지. 인터넷 주소면 false.
pub fn is_local_network(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback(),
    }
}

/// 접속 수를 세는 도우미. 태스크가 끝나면 자동으로 줄어든다.
struct ConnectionGuard(Arc<Shared>);

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::SeqCst);
    }
}

fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES))
}

async fn reject_full(stream: TcpStream) {
    if let Ok(mut ws) = tokio_tungstenite::accept_async_with_config(stream, Some(ws_config())).await
    {
        let _ = send(
            &mut ws,
            &ServerMessage::Error {
                code: ErrorCode::ServerFull,
                message: "서버 접속자가 너무 많음".into(),
            },
        )
        .await;
        let _ = ws.close(None).await;
    }
}

async fn send(
    ws: &mut WebSocketStream<TcpStream>,
    msg: &ServerMessage,
) -> Result<(), tokio_tungstenite::tungstenite::Error> {
    let text = serde_json::to_string(msg).expect("서버 메시지 직렬화는 실패하지 않음");
    ws.send(Message::text(text)).await
}

fn error(code: ErrorCode, message: impl Into<String>) -> ServerMessage {
    ServerMessage::Error {
        code,
        message: message.into(),
    }
}

/// 다음 텍스트 메시지를 기다린다. ping/pong은 건너뛴다.
async fn next_text(ws: &mut WebSocketStream<TcpStream>) -> Result<Option<String>, String> {
    while let Some(msg) = ws.next().await {
        match msg.map_err(|e| e.to_string())? {
            Message::Text(t) => return Ok(Some(t.as_str().to_owned())),
            Message::Close(_) => return Ok(None),
            Message::Binary(_) => return Err("바이너리 메시지는 받지 않음".into()),
            _ => continue,
        }
    }
    Ok(None)
}

async fn handle_connection(
    shared: Arc<Shared>,
    stream: TcpStream,
    addr: SocketAddr,
) -> Result<(), String> {
    let _ = stream.set_nodelay(true);
    let mut ws = tokio_tungstenite::accept_async_with_config(stream, Some(ws_config()))
        .await
        .map_err(|e| format!("웹소켓 핸드셰이크 실패: {e}"))?;

    // 1. challenge
    let nonce = URL_SAFE_NO_PAD.encode(random_bytes::<32>().map_err(|e| e.to_string())?);
    send(
        &mut ws,
        &ServerMessage::Challenge {
            protocol: PROTOCOL_VERSION,
            nonce: nonce.clone(),
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    // 2. join
    let first = match tokio::time::timeout(shared.config.join_timeout, next_text(&mut ws)).await {
        Ok(r) => r?,
        Err(_) => {
            let _ = send(&mut ws, &error(ErrorCode::Timeout, "입장 시간 초과")).await;
            return Err("입장 시간 초과".into());
        }
    };
    let Some(first) = first else {
        return Ok(());
    };
    if let Ok(ClientMessage::Revoke { revocation }) = serde_json::from_str::<ClientMessage>(&first)
    {
        let reply = match revoke(&shared, &revocation) {
            Ok(()) => {
                log::warn!("{addr}: 키 {} 를 폐기함", revocation.key.short());
                ServerMessage::Revoked {
                    key: revocation.key,
                }
            }
            Err(message) => error(ErrorCode::BadSignature, message),
        };
        let _ = send(&mut ws, &reply).await;
        let _ = ws.close(None).await;
        return Ok(());
    }
    if let Ok(msg @ ClientMessage::Online { .. }) = serde_json::from_str::<ClientMessage>(&first) {
        return run_online(&shared, &mut ws, msg, &nonce, addr).await;
    }
    let (room, peer) = match check_join(&first, &nonce) {
        Ok(v) => v,
        Err((code, message)) => {
            let _ = send(&mut ws, &error(code, message.clone())).await;
            let _ = ws.close(None).await;
            return Err(message);
        }
    };

    // 3. 방에 등록
    let conn_id = shared.next_conn_id.fetch_add(1, Ordering::SeqCst);
    let (tx, mut rx) = mpsc::channel::<ServerMessage>(256);
    let existing = match register(&shared, &room, peer, conn_id, tx) {
        Ok(peers) => peers,
        Err((code, message)) => {
            let _ = send(&mut ws, &error(code, message.clone())).await;
            let _ = ws.close(None).await;
            return Err(message);
        }
    };
    log::info!(
        "{addr}: {} 가 방 '{room}'에 들어옴 (방 인원 {}명)",
        peer.short(),
        existing.len() + 1
    );
    let welcome = ServerMessage::Welcome {
        room: room.clone(),
        peers: existing,
    };
    let result = async {
        send(&mut ws, &welcome).await.map_err(|e| e.to_string())?;
        run_member(&shared, &mut ws, &mut rx, Place::Room(&room), peer).await
    }
    .await;

    // 4. 정리
    unregister(&shared, &room, peer, conn_id);
    log::info!("{addr}: {} 가 방 '{room}'에서 나감", peer.short());
    result
}

/// 로비 접속 하나를 끝날 때까지 돌린다.
async fn run_online(
    shared: &Shared,
    ws: &mut WebSocketStream<TcpStream>,
    msg: ClientMessage,
    nonce: &str,
    addr: SocketAddr,
) -> Result<(), String> {
    let conn_id = shared.next_conn_id.fetch_add(1, Ordering::SeqCst);
    let (tx, mut rx) = mpsc::channel::<ServerMessage>(256);
    let peer = match check_online(msg, nonce)
        .and_then(|(peer, nickname)| register_online(shared, peer, nickname, conn_id, tx))
    {
        Ok(peer) => peer,
        Err((code, message)) => {
            let _ = send(ws, &error(code, message.clone())).await;
            let _ = ws.close(None).await;
            return Err(message);
        }
    };
    log::info!("{addr}: {} 가 로비에 들어옴", peer.short());
    let hello = ServerMessage::Online {
        server: shared.config.server_id.clone(),
    };
    let result = async {
        send(ws, &hello).await.map_err(|e| e.to_string())?;
        run_member(shared, ws, &mut rx, Place::Lobby, peer).await
    }
    .await;
    unregister_online(shared, peer, conn_id);
    log::info!("{addr}: {} 가 로비에서 나감", peer.short());
    result
}

fn check_online(
    msg: ClientMessage,
    nonce: &str,
) -> Result<(PublicKey, String), (ErrorCode, String)> {
    let ClientMessage::Online {
        protocol,
        peer,
        nickname,
        signature,
    } = msg
    else {
        return Err((ErrorCode::BadRequest, "로비 접속 메시지가 아님".into()));
    };
    if protocol != PROTOCOL_VERSION {
        return Err((
            ErrorCode::ProtocolMismatch,
            format!("서버는 프로토콜 {PROTOCOL_VERSION}, 클라이언트는 {protocol}"),
        ));
    }
    peer.verify(&online_signing_bytes(nonce, &nickname, &peer), &signature)
        .map_err(|_| (ErrorCode::BadSignature, "로비 접속 서명이 맞지 않음".into()))?;
    let nickname = clean_nickname(&nickname).map_err(|e| (ErrorCode::BadRequest, e.to_string()))?;
    Ok((peer, nickname))
}

fn register_online(
    shared: &Shared,
    peer: PublicKey,
    nickname: String,
    conn_id: u64,
    tx: mpsc::Sender<ServerMessage>,
) -> Result<PublicKey, (ErrorCode, String)> {
    // 태그는 클라이언트가 말하는 대로 믿지 않고 키에서 계산한다 (잠금 밖에서).
    let tag = Tag::of(&peer);
    let mut state = shared.state.lock().expect("상태 잠금");
    if state.revoked.contains(&peer) {
        return Err((ErrorCode::Revoked, "폐기된 키라 들어올 수 없음".into()));
    }
    let entry = state.lobby.entry(peer).or_insert_with(|| Online {
        nickname: String::new(),
        tag,
        conns: Vec::new(),
    });
    entry.nickname = nickname;
    if entry.conns.len() >= MAX_CONNS_PER_KEY {
        // 가장 오래된 접속을 놓아준다 (통로가 닫히면 그 접속이 끝난다).
        entry.conns.remove(0);
    }
    entry.conns.push((conn_id, tx));
    Ok(peer)
}

fn unregister_online(shared: &Shared, peer: PublicKey, conn_id: u64) {
    let mut state = shared.state.lock().expect("상태 잠금");
    if let Some(entry) = state.lobby.get_mut(&peer) {
        entry.conns.retain(|(id, _)| *id != conn_id);
        if entry.conns.is_empty() {
            state.lobby.remove(&peer);
        }
    }
}

fn check_join(text: &str, nonce: &str) -> Result<(String, PublicKey), (ErrorCode, String)> {
    let msg: ClientMessage = serde_json::from_str(text)
        .map_err(|e| (ErrorCode::BadRequest, format!("메시지 형식 오류: {e}")))?;
    let ClientMessage::Join {
        protocol,
        room,
        peer,
        signature,
    } = msg
    else {
        return Err((ErrorCode::BadRequest, "먼저 입장(join)해야 함".into()));
    };
    if protocol != PROTOCOL_VERSION {
        return Err((
            ErrorCode::ProtocolMismatch,
            format!("서버는 프로토콜 {PROTOCOL_VERSION}, 클라이언트는 {protocol}"),
        ));
    }
    if !is_valid_room_name(&room) {
        return Err((
            ErrorCode::BadRoom,
            "방 이름은 글자, 숫자, -, _ 로 1~64자".into(),
        ));
    }
    peer.verify(&join_signing_bytes(nonce, &room, &peer), &signature)
        .map_err(|_| (ErrorCode::BadSignature, "입장 서명이 맞지 않음".into()))?;
    Ok((room, peer))
}

fn register(
    shared: &Shared,
    room: &str,
    peer: PublicKey,
    conn_id: u64,
    tx: mpsc::Sender<ServerMessage>,
) -> Result<Vec<PublicKey>, (ErrorCode, String)> {
    let mut state = shared.state.lock().expect("상태 잠금");
    if state.revoked.contains(&peer) {
        return Err((ErrorCode::Revoked, "폐기된 키라 들어올 수 없음".into()));
    }
    let members = state.rooms.entry(room.to_owned()).or_default();
    if members.contains_key(&peer) {
        return Err((ErrorCode::AlreadyJoined, "같은 키가 이미 방에 있음".into()));
    }
    if members.len() >= MAX_ROOM_PEERS {
        return Err((
            ErrorCode::RoomFull,
            format!("방이 가득 참 (최대 {MAX_ROOM_PEERS}명)"),
        ));
    }
    // 먼저 들어온 사람부터 (클라이언트가 이 순서로 방장을 정한다).
    let mut existing: Vec<(u64, PublicKey)> = members.iter().map(|(k, m)| (m.joined, *k)).collect();
    existing.sort();
    for member in members.values() {
        let _ = member.tx.try_send(ServerMessage::PeerJoined { peer });
    }
    state.next_join += 1;
    let joined = state.next_join;
    let members = state.rooms.get_mut(room).expect("방금 만든 방");
    members.insert(
        peer,
        Member {
            conn_id,
            joined,
            tx,
        },
    );
    Ok(existing.into_iter().map(|(_, k)| k).collect())
}

/// 폐기 증명서를 확인하고 그 키를 막는다. 방에 있으면 내보낸다.
fn revoke(shared: &Shared, revocation: &Revocation) -> Result<(), String> {
    revocation
        .verify()
        .map_err(|_| "폐기 증명서 서명이 그 키의 것이 아님".to_owned())?;
    let key = revocation.key;
    let mut state = shared.state.lock().expect("상태 잠금");
    if !state.revoked.insert(key) {
        return Ok(()); // 이미 폐기됨
    }
    if let Some(path) = &shared.config.revoked_file {
        if let Err(e) = append_revoked(path, revocation) {
            log::error!("폐기 목록 파일에 쓰지 못함 ({}): {e}", path.display());
        }
    }
    // 그 키가 들어가 있는 방에서 내보낸다. 멤버를 지우면 그 접속의 보낼 통로가 닫혀 접속이 끝난다.
    let mut empty = Vec::new();
    for (name, members) in state.rooms.iter_mut() {
        if let Some(member) = members.remove(&key) {
            let _ = member.tx.try_send(ServerMessage::Error {
                code: ErrorCode::Revoked,
                message: "이 키가 폐기되어 방에서 내보냄".into(),
            });
            for other in members.values() {
                let _ = other.tx.try_send(ServerMessage::PeerLeft { peer: key });
            }
        }
        if members.is_empty() {
            empty.push(name.clone());
        }
    }
    for name in empty {
        state.rooms.remove(&name);
    }
    if let Some(entry) = state.lobby.remove(&key) {
        for (_, tx) in entry.conns {
            let _ = tx.try_send(ServerMessage::Error {
                code: ErrorCode::Revoked,
                message: "이 키가 폐기되어 로비에서 내보냄".into(),
            });
        }
    }
    Ok(())
}

fn load_revoked(path: &std::path::Path) -> std::io::Result<HashSet<PublicKey>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(e) => return Err(e),
    };
    let mut keys = HashSet::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match Revocation::from_text(line) {
            Ok(r) => {
                keys.insert(r.key);
            }
            Err(e) => log::warn!("폐기 목록 {}번째 줄을 건너뜀: {e}", i + 1),
        }
    }
    Ok(keys)
}

fn append_revoked(path: &std::path::Path, revocation: &Revocation) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{}", revocation.to_text())
}

fn unregister(shared: &Shared, room: &str, peer: PublicKey, conn_id: u64) {
    let mut state = shared.state.lock().expect("상태 잠금");
    let Some(members) = state.rooms.get_mut(room) else {
        return;
    };
    if members.get(&peer).map(|m| m.conn_id) != Some(conn_id) {
        return;
    }
    members.remove(&peer);
    for member in members.values() {
        let _ = member.tx.try_send(ServerMessage::PeerLeft { peer });
    }
    if members.is_empty() {
        state.rooms.remove(room);
    }
}

/// 간단한 토큰 버킷.
struct RateLimit {
    tokens: f64,
    rate: f64,
    burst: f64,
    last: Instant,
}

impl RateLimit {
    fn new(rate: f64, burst: f64) -> Self {
        Self {
            tokens: burst,
            rate,
            burst,
            last: Instant::now(),
        }
    }

    fn allow(&mut self) -> bool {
        let now = Instant::now();
        self.tokens =
            (self.tokens + now.duration_since(self.last).as_secs_f64() * self.rate).min(self.burst);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// 접속이 들어가 있는 곳.
#[derive(Clone, Copy)]
enum Place<'a> {
    Room(&'a str),
    Lobby,
}

async fn run_member(
    shared: &Shared,
    ws: &mut WebSocketStream<TcpStream>,
    rx: &mut mpsc::Receiver<ServerMessage>,
    place: Place<'_>,
    me: PublicKey,
) -> Result<(), String> {
    let cfg = &shared.config;
    let mut ping = tokio::time::interval(cfg.ping_interval);
    ping.tick().await;
    let mut limit = RateLimit::new(cfg.messages_per_second, cfg.message_burst);
    let mut find_limit = RateLimit::new(FIND_RATE, FIND_BURST);
    let mut strikes = 0u32;
    let mut last_seen = Instant::now();

    loop {
        tokio::select! {
            out = rx.recv() => {
                let Some(out) = out else { return Ok(()) };
                send(ws, &out).await.map_err(|e| e.to_string())?;
            }
            _ = ping.tick() => {
                if last_seen.elapsed() > cfg.idle_timeout {
                    return Err("응답 없음".into());
                }
                ws.send(Message::Ping(Vec::new().into())).await.map_err(|e| e.to_string())?;
            }
            incoming = ws.next() => {
                let Some(incoming) = incoming else { return Ok(()) };
                let incoming = incoming.map_err(|e| e.to_string())?;
                last_seen = Instant::now();
                let text = match incoming {
                    Message::Text(t) => t,
                    Message::Close(_) => return Ok(()),
                    Message::Binary(_) => {
                        send(ws, &error(ErrorCode::BadRequest, "바이너리 메시지는 받지 않음"))
                            .await
                            .map_err(|e| e.to_string())?;
                        continue;
                    }
                    _ => continue,
                };
                if !limit.allow() {
                    strikes += 1;
                    if strikes > 50 {
                        return Err("메시지를 너무 많이 보냄".into());
                    }
                    send(ws, &error(ErrorCode::RateLimited, "메시지를 너무 많이 보냄"))
                        .await
                        .map_err(|e| e.to_string())?;
                    continue;
                }
                let reply = handle_client_message(shared, place, me, text.as_str(), &mut find_limit);
                if let Some(reply) = reply {
                    send(ws, &reply).await.map_err(|e| e.to_string())?;
                }
            }
        }
    }
}

fn handle_client_message(
    shared: &Shared,
    place: Place<'_>,
    me: PublicKey,
    text: &str,
    find_limit: &mut RateLimit,
) -> Option<ServerMessage> {
    let msg: ClientMessage = match serde_json::from_str(text) {
        Ok(m) => m,
        Err(e) => {
            return Some(error(
                ErrorCode::BadRequest,
                format!("메시지 형식 오류: {e}"),
            ))
        }
    };
    match msg {
        ClientMessage::Join { .. } | ClientMessage::Online { .. } => {
            Some(error(ErrorCode::BadRequest, "이미 입장함"))
        }
        ClientMessage::Find { nickname, tag } => {
            if !matches!(place, Place::Lobby) {
                return Some(error(ErrorCode::BadRequest, "로비에서만 찾을 수 있음"));
            }
            if !find_limit.allow() {
                return Some(error(ErrorCode::RateLimited, "찾기를 너무 자주 함"));
            }
            let state = shared.state.lock().expect("상태 잠금");
            let keys = state
                .lobby
                .iter()
                .filter(|(_, o)| o.tag == tag && same_nickname(&o.nickname, &nickname))
                .map(|(k, _)| *k)
                .take(MAX_FOUND)
                .collect();
            Some(ServerMessage::Found {
                nickname,
                tag,
                keys,
            })
        }
        ClientMessage::Revoke { revocation } => match revoke(shared, &revocation) {
            Ok(()) => Some(ServerMessage::Revoked {
                key: revocation.key,
            }),
            Err(message) => Some(error(ErrorCode::BadSignature, message)),
        },
        ClientMessage::Relay { to, envelope } if matches!(place, Place::Lobby) => {
            if envelope.payload.len() > MAX_LOBBY_BYTES {
                return Some(error(ErrorCode::BadRequest, "로비 메시지가 너무 김"));
            }
            // 받는 사람이 없어도 알리지 않는다 (켜져 있는지는 친구끼리만 서로 알린다).
            let state = shared.state.lock().expect("상태 잠금");
            for (_, tx) in state.lobby.get(&to).iter().flat_map(|o| &o.conns) {
                let _ = tx.try_send(ServerMessage::Relay {
                    from: me,
                    envelope: envelope.clone(),
                });
            }
            None
        }
        ClientMessage::Relay { to, envelope } => {
            let Place::Room(room) = place else {
                return None;
            };
            let state = shared.state.lock().expect("상태 잠금");
            let target = state.rooms.get(room).and_then(|m| m.get(&to));
            match target {
                Some(member) if to != me => {
                    if member
                        .tx
                        .try_send(ServerMessage::Relay { from: me, envelope })
                        .is_err()
                    {
                        log::warn!("{} 에게 보낼 메시지가 밀려 버림", to.short());
                    }
                    None
                }
                _ => Some(error(ErrorCode::UnknownPeer, "받는 사람이 방에 없음")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_allows_burst_then_blocks() {
        let mut limit = RateLimit::new(1.0, 3.0);
        assert!(limit.allow());
        assert!(limit.allow());
        assert!(limit.allow());
        assert!(!limit.allow());
    }

    #[test]
    fn only_home_addresses_are_local() {
        for home in [
            "127.0.0.1",
            "192.168.0.10",
            "10.1.2.3",
            "172.16.0.1",
            "169.254.1.1",
            "::1",
        ] {
            assert!(is_local_network(&home.parse().unwrap()), "{home}");
        }
        for outside in ["8.8.8.8", "172.32.0.1", "100.64.0.1", "2001:db8::1"] {
            assert!(!is_local_network(&outside.parse().unwrap()), "{outside}");
        }
    }
}
