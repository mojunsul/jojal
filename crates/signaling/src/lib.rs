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
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{accept_hdr_async_with_config, WebSocketStream};

mod ice;
mod limits;

pub use ice::IceConfig;
use limits::{visitor, Limits, Seat};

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
    /// 이 컴퓨터의 `cloudflared`(Cloudflare Tunnel)를 거쳐 온 접속을 실제 주소로 센다.
    /// 터널을 쓰지 않으면 꺼 둔다. 켜면 이 컴퓨터에서 온 접속의 `CF-Connecting-IP` 헤더를 믿는다.
    pub cloudflare_tunnel: bool,
    /// 인터넷 주소 하나가 동시에 열 수 있는 접속 수 (집 안 주소는 세지 않는다)
    pub per_address_connections: usize,
    /// 상대가 읽지 않아 보내기가 막혔을 때 끊기까지의 시간
    pub send_timeout: Duration,
    /// 폐기 목록에 담을 최대 키 수
    pub max_revoked: usize,
    /// 방에 들어온 앱에 알려 줄 STUN/TURN 서버
    pub ice: IceConfig,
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

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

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
            cloudflare_tunnel: false,
            // 앱 하나가 접속 둘(로비, 통화)을 쓴다. 한 공유기 뒤에 여러 명이 있어도 넉넉하다.
            per_address_connections: 32,
            send_timeout: Duration::from_secs(10),
            max_revoked: 10_000,
            ice: IceConfig::default(),
            server_id: random_id(),
        }
    }
}

impl ServerConfig {
    /// 이 주소에서 온 접속을 받을지.
    fn accepts(&self, from: &IpAddr) -> bool {
        !self.local_only || is_local_network(from)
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
    limits: Limits,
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
        limits: Limits::new(config.per_address_connections),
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
        if !shared.config.accepts(&addr.ip()) {
            log::warn!("{addr}: 집 밖에서 온 접속이라 받지 않음");
            continue;
        }
        // 터널을 거쳐 온 접속은 여기서 이 컴퓨터로 보인다. 실제 주소는 인사할 때 헤더를 보고 센다.
        let Some(seat) = shared.limits.enter(addr.ip(), Instant::now()) else {
            log::debug!("{addr}: 이 주소의 접속이 너무 많아 받지 않음");
            continue;
        };
        let shared = shared.clone();
        let current = shared.connections.fetch_add(1, Ordering::SeqCst);
        connections.spawn(async move {
            let _guard = ConnectionGuard(shared.clone());
            if current >= shared.config.max_connections {
                log::warn!(
                    "{addr}: 접속 수 상한({})에 걸림",
                    shared.config.max_connections
                );
                let _ = tokio::time::timeout(shared.config.join_timeout, reject_full(stream)).await;
                return;
            }
            if let Err(e) = handle_connection(shared.clone(), stream, addr, seat).await {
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
            Ok((n, from)) if is_question(&buf[..n], &from.ip()) => {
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

/// 답해도 되는 찾기 질문인지.
fn is_question(data: &[u8], from: &IpAddr) -> bool {
    data == QUERY.as_slice() && is_local_network(from)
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

/// 보내되, 상대가 읽지 않아 `limit`보다 오래 막히면 그만둔다.
async fn push(
    ws: &mut WebSocketStream<TcpStream>,
    msg: Message,
    limit: Duration,
) -> Result<(), String> {
    match tokio::time::timeout(limit, ws.send(msg)).await {
        Ok(sent) => sent.map_err(|e| e.to_string()),
        Err(_) => Err("상대가 메시지를 받지 않음".into()),
    }
}

/// 웹소켓 인사를 한다. 터널을 거쳐 왔으면 실제 주소를 알아내 그 주소의 자리로 바꿔 앉는다.
async fn shake_hands(
    shared: &Shared,
    stream: TcpStream,
    addr: SocketAddr,
    seat: Seat,
) -> Result<(WebSocketStream<TcpStream>, SocketAddr, Seat), String> {
    let mut place = (addr, Some(seat));
    // 라이브러리가 정한 모양이라 오류 값의 크기를 줄일 수 없다.
    #[allow(clippy::result_large_err)]
    let check = |request: &Request, response: Response| {
        let header = request
            .headers()
            .get("CF-Connecting-IP")
            .and_then(|v| v.to_str().ok());
        let ip = visitor(addr.ip(), header, shared.config.cloudflare_tunnel);
        if ip != addr.ip() {
            place = (
                SocketAddr::new(ip, addr.port()),
                shared.limits.enter(ip, Instant::now()),
            );
        }
        if place.1.is_some() {
            return Ok(response);
        }
        let mut refusal = ErrorResponse::new(None);
        *refusal.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        Err(refusal)
    };
    let hello = accept_hdr_async_with_config(stream, check, Some(ws_config()));
    let ws = tokio::time::timeout(shared.config.join_timeout, hello)
        .await
        .map_err(|_| "웹소켓 인사가 너무 오래 걸림".to_owned())?
        .map_err(|e| format!("웹소켓 핸드셰이크 실패: {e}"))?;
    match place {
        (addr, Some(seat)) => Ok((ws, addr, seat)),
        (addr, None) => Err(format!("{addr}: 이 주소의 접속이 너무 많음")),
    }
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
    seat: Seat,
) -> Result<(), String> {
    let _ = stream.set_nodelay(true);
    let (mut ws, addr, seat) = shake_hands(&shared, stream, addr, seat).await?;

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
        let reply = match revoke(&shared, &seat, &revocation) {
            Ok(()) => {
                log::warn!("{addr}: 키 {} 를 폐기함", revocation.key.short());
                ServerMessage::Revoked {
                    key: revocation.key,
                }
            }
            Err((code, message)) => error(code, message),
        };
        let _ = send(&mut ws, &reply).await;
        let _ = ws.close(None).await;
        return Ok(());
    }
    if let Ok(msg @ ClientMessage::Online { .. }) = serde_json::from_str::<ClientMessage>(&first) {
        return run_online(&shared, &mut ws, msg, &nonce, addr, &seat).await;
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
        ice: shared.config.ice.servers(&peer, unix_now()),
    };
    let result = async {
        send(&mut ws, &welcome).await.map_err(|e| e.to_string())?;
        run_member(&shared, &mut ws, &mut rx, Place::Room(&room), peer, &seat).await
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
    seat: &Seat,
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
        run_member(shared, ws, &mut rx, Place::Lobby, peer, seat).await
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
///
/// 아무 키나 만들어 폐기할 수 있으므로, 주소마다의 횟수와 목록 크기에 상한을 둔다.
fn revoke(
    shared: &Shared,
    seat: &Seat,
    revocation: &Revocation,
) -> Result<(), (ErrorCode, String)> {
    revocation.verify().map_err(|_| {
        (
            ErrorCode::BadSignature,
            "폐기 증명서 서명이 그 키의 것이 아님".to_owned(),
        )
    })?;
    let key = revocation.key;
    let mut state = shared.state.lock().expect("상태 잠금");
    if state.revoked.contains(&key) {
        return Ok(()); // 이미 폐기됨
    }
    if state.revoked.len() >= shared.config.max_revoked {
        log::error!("폐기 목록이 가득 차서 {} 를 넣지 못함", key.short());
        return Err((ErrorCode::ServerFull, "서버의 폐기 목록이 가득 참".into()));
    }
    if !seat.may_revoke(Instant::now()) {
        return Err((ErrorCode::RateLimited, "폐기 요청이 너무 잦음".into()));
    }
    state.revoked.insert(key);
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
        Self::starting(rate, burst, Instant::now())
    }

    fn starting(rate: f64, burst: f64, now: Instant) -> Self {
        Self {
            tokens: burst,
            rate,
            burst,
            last: now,
        }
    }

    fn allow(&mut self) -> bool {
        self.allow_at(Instant::now())
    }

    fn allow_at(&mut self, now: Instant) -> bool {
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
    seat: &Seat,
) -> Result<(), String> {
    let cfg = &shared.config;
    let mut ping = tokio::time::interval(cfg.ping_interval);
    ping.tick().await;
    let mut limit = RateLimit::new(cfg.messages_per_second, cfg.message_burst);
    let mut find_limit = RateLimit::new(FIND_RATE, FIND_BURST);
    let mut strikes = 0u32;
    let mut last_seen = Instant::now();
    let text = |msg: &ServerMessage| {
        Message::text(serde_json::to_string(msg).expect("서버 메시지 직렬화는 실패하지 않음"))
    };

    loop {
        tokio::select! {
            out = rx.recv() => {
                let Some(out) = out else { return Ok(()) };
                push(ws, text(&out), cfg.send_timeout).await?;
            }
            _ = ping.tick() => {
                if last_seen.elapsed() > cfg.idle_timeout {
                    return Err("응답 없음".into());
                }
                push(ws, Message::Ping(Vec::new().into()), cfg.send_timeout).await?;
            }
            incoming = ws.next() => {
                let Some(incoming) = incoming else { return Ok(()) };
                let incoming = incoming.map_err(|e| e.to_string())?;
                last_seen = Instant::now();
                let request = match incoming {
                    Message::Text(t) => t,
                    Message::Close(_) => return Ok(()),
                    Message::Binary(_) => {
                        let no = error(ErrorCode::BadRequest, "바이너리 메시지는 받지 않음");
                        push(ws, text(&no), cfg.send_timeout).await?;
                        continue;
                    }
                    _ => continue,
                };
                if !limit.allow() {
                    strikes += 1;
                    if strikes > 50 {
                        return Err("메시지를 너무 많이 보냄".into());
                    }
                    let no = error(ErrorCode::RateLimited, "메시지를 너무 많이 보냄");
                    push(ws, text(&no), cfg.send_timeout).await?;
                    continue;
                }
                let reply = handle_client_message(shared, seat, place, me, request.as_str(), &mut find_limit);
                if let Some(reply) = reply {
                    push(ws, text(&reply), cfg.send_timeout).await?;
                }
            }
        }
    }
}

fn handle_client_message(
    shared: &Shared,
    seat: &Seat,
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
        ClientMessage::Revoke { revocation } => match revoke(shared, seat, &revocation) {
            Ok(()) => Some(ServerMessage::Revoked {
                key: revocation.key,
            }),
            Err((code, message)) => Some(error(code, message)),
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
    use jojal_protocol::{Envelope, Identity};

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

    fn shared_with(config: ServerConfig) -> Shared {
        Shared {
            limits: Limits::new(config.per_address_connections),
            config,
            state: Mutex::new(State::default()),
            connections: AtomicUsize::new(0),
            next_conn_id: AtomicU64::new(1),
        }
    }

    fn shared() -> Shared {
        shared_with(ServerConfig::default())
    }

    fn at_home(s: &Shared) -> Seat {
        let ip = IpAddr::from([127, 0, 0, 1]);
        s.limits.enter(ip, Instant::now()).unwrap()
    }

    fn key() -> PublicKey {
        Identity::generate().unwrap().public_key()
    }

    type Rx = mpsc::Receiver<ServerMessage>;

    /// 방에 넣고 받을 통로를 돌려준다.
    fn enter(s: &Shared, room: &str, peer: PublicKey, conn_id: u64) -> (Vec<PublicKey>, Rx) {
        let (tx, rx) = mpsc::channel(16);
        (register(s, room, peer, conn_id, tx).unwrap(), rx)
    }

    fn enter_lobby(s: &Shared, peer: PublicKey, nickname: &str, conn_id: u64) -> Rx {
        let (tx, rx) = mpsc::channel(16);
        register_online(s, peer, nickname.into(), conn_id, tx).unwrap();
        rx
    }

    fn code(r: &Option<ServerMessage>) -> Option<ErrorCode> {
        match r {
            Some(ServerMessage::Error { code, .. }) => Some(*code),
            _ => None,
        }
    }

    /// 방이나 로비에 있는 `me`가 보낸 메시지에 서버가 바로 하는 답.
    fn say(
        s: &Shared,
        place: Place<'_>,
        me: PublicKey,
        msg: &ClientMessage,
    ) -> Option<ServerMessage> {
        let mut find = RateLimit::new(FIND_RATE, FIND_BURST);
        handle_client_message(
            s,
            &at_home(s),
            place,
            me,
            &serde_json::to_string(msg).unwrap(),
            &mut find,
        )
    }

    fn envelope(len: usize) -> Envelope {
        Envelope {
            payload: "x".repeat(len),
            signature: String::new(),
        }
    }

    fn temp_file(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("jojal-signaling-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("revoked.txt")
    }

    #[test]
    fn rate_limit_refills_with_time_up_to_the_burst() {
        let mut limit = RateLimit::new(2.0, 3.0);
        while limit.allow() {}
        // 1초 지난 것으로 하면 2개, 아주 오래 지나도 3개까지만
        limit.tokens = 0.0;
        limit.last = Instant::now() - Duration::from_secs(1);
        assert_eq!((0..9).filter(|_| limit.allow()).count(), 2);
        limit.last = Instant::now() - Duration::from_secs(100);
        assert_eq!((0..9).filter(|_| limit.allow()).count(), 3);
    }

    #[test]
    fn server_id_is_random() {
        let (a, b) = (random_id(), random_id());
        assert_eq!(a.len(), 22, "16바이트 base64url");
        assert_ne!(a, b);
    }

    #[test]
    fn default_limits_fit_the_app() {
        let c = ServerConfig::default();
        // 앱은 초당 16개, 한 번에 80개까지 보낸다 (jojal-core의 SEND_RATE, SEND_BURST)
        assert!(c.messages_per_second > 16.0 && c.message_burst > 80.0);
        // ping을 두 번 놓칠 때까지는 끊지 않는다
        assert!(c.idle_timeout >= c.ping_interval * 2);
        assert!(!c.local_only);
    }

    #[test]
    fn connection_count_goes_down_when_a_connection_ends() {
        let s = Arc::new(shared());
        s.connections.fetch_add(2, Ordering::SeqCst);
        drop(ConnectionGuard(s.clone()));
        assert_eq!(s.connections.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn room_lists_people_in_the_order_they_came() {
        let s = shared();
        let (a, b, c) = (key(), key(), key());
        let (seen, mut rx_a) = enter(&s, "방", a, 1);
        assert!(seen.is_empty());
        let (seen, mut rx_b) = enter(&s, "방", b, 2);
        assert_eq!(seen, [a]);
        let (seen, _rx_c) = enter(&s, "방", c, 3);
        assert_eq!(seen, [a, b]);
        assert_eq!(rx_a.try_recv(), Ok(ServerMessage::PeerJoined { peer: b }));
        assert_eq!(rx_a.try_recv(), Ok(ServerMessage::PeerJoined { peer: c }));
        assert_eq!(rx_b.try_recv(), Ok(ServerMessage::PeerJoined { peer: c }));

        // a가 나갔다 다시 들어오면 맨 뒤로 간다 (방장은 b)
        unregister(&s, "방", a, 1);
        assert_eq!(rx_b.try_recv(), Ok(ServerMessage::PeerLeft { peer: a }));
        assert_eq!(enter(&s, "방", a, 4).0, [b, c]);
    }

    #[test]
    fn room_refuses_the_same_key_and_the_ninth_person() {
        let s = shared();
        let keys: Vec<_> = (0..MAX_ROOM_PEERS).map(|_| key()).collect();
        let _rx: Vec<_> = keys.iter().map(|k| enter(&s, "방", *k, 1)).collect();
        let refused = |k| {
            let (tx, _rx) = mpsc::channel(1);
            register(&s, "방", k, 2, tx).unwrap_err().0
        };
        assert_eq!(refused(keys[0]), ErrorCode::AlreadyJoined);
        assert_eq!(refused(key()), ErrorCode::RoomFull);
        s.state.lock().unwrap().revoked.insert(keys[1]);
        assert_eq!(refused(keys[1]), ErrorCode::Revoked);
    }

    #[test]
    fn late_goodbye_of_an_old_connection_is_ignored() {
        let s = shared();
        let a = key();
        let _rx = enter(&s, "방", a, 7);
        unregister(&s, "방", a, 6);
        unregister(&s, "없는방", a, 7);
        assert!(s.state.lock().unwrap().rooms["방"].contains_key(&a));
        // 마지막 사람이 나가면 방도 없어진다
        unregister(&s, "방", a, 7);
        assert!(s.state.lock().unwrap().rooms.is_empty());
    }

    #[test]
    fn join_is_checked_before_entering() {
        let id = Identity::generate().unwrap();
        let peer = id.public_key();
        let join = |protocol, room: &str, nonce: &str| {
            let msg = ClientMessage::Join {
                protocol,
                room: room.into(),
                peer,
                signature: id.sign(&join_signing_bytes(nonce, room, &peer)),
            };
            check_join(&serde_json::to_string(&msg).unwrap(), "n")
        };
        assert_eq!(
            join(PROTOCOL_VERSION, "방", "n").unwrap(),
            ("방".into(), peer)
        );
        let code = |r: Result<_, (ErrorCode, String)>| r.unwrap_err().0;
        assert_eq!(
            code(join(PROTOCOL_VERSION + 1, "방", "n")),
            ErrorCode::ProtocolMismatch
        );
        assert_eq!(
            code(join(PROTOCOL_VERSION, "빈 칸", "n")),
            ErrorCode::BadRoom
        );
        // 다른 접속에서 받은 nonce에 한 서명은 다시 쓸 수 없다
        assert_eq!(
            code(join(PROTOCOL_VERSION, "방", "old")),
            ErrorCode::BadSignature
        );
        assert_eq!(code(check_join("{", "n")), ErrorCode::BadRequest);
        let relay = serde_json::to_string(&ClientMessage::Relay {
            to: peer,
            envelope: envelope(1),
        })
        .unwrap();
        assert_eq!(code(check_join(&relay, "n")), ErrorCode::BadRequest);
    }

    #[test]
    fn going_online_is_checked_before_entering() {
        let id = Identity::generate().unwrap();
        let peer = id.public_key();
        let online = |protocol, nickname: &str, nonce: &str| {
            let msg = ClientMessage::Online {
                protocol,
                peer,
                nickname: nickname.into(),
                signature: id.sign(&online_signing_bytes(nonce, nickname, &peer)),
            };
            check_online(msg, "n")
        };
        // 닉네임은 다듬어서 받는다
        assert_eq!(
            online(PROTOCOL_VERSION, " 가  나 ", "n").unwrap(),
            (peer, "가 나".into())
        );
        let code = |r: Result<_, (ErrorCode, String)>| r.unwrap_err().0;
        assert_eq!(
            code(online(PROTOCOL_VERSION + 1, "가", "n")),
            ErrorCode::ProtocolMismatch
        );
        assert_eq!(
            code(online(PROTOCOL_VERSION, "가", "old")),
            ErrorCode::BadSignature
        );
        assert_eq!(
            code(online(PROTOCOL_VERSION, "a/b", "n")),
            ErrorCode::BadRequest
        );
        let find = ClientMessage::Find {
            nickname: "가".into(),
            tag: Tag::of(&peer),
        };
        assert_eq!(code(check_online(find, "n")), ErrorCode::BadRequest);
    }

    #[test]
    fn fifth_connection_of_a_key_replaces_the_oldest() {
        let s = shared();
        let a = key();
        let mut rx: Vec<Rx> = (1..=MAX_CONNS_PER_KEY as u64)
            .map(|id| enter_lobby(&s, a, "옛이름", id))
            .collect();
        assert!(matches!(
            rx[0].try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        let _new = enter_lobby(&s, a, "새이름", 99);
        // 통로가 닫히면 그 접속이 끝난다
        assert!(matches!(
            rx[0].try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ));
        assert!(matches!(
            rx[1].try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        {
            let state = s.state.lock().unwrap();
            let me = &state.lobby[&a];
            assert_eq!((me.nickname.as_str(), me.conns.len()), ("새이름", 4));
            assert_eq!(me.tag, Tag::of(&a), "태그는 키에서 계산한다");
        }
        for id in [2, 3, 4] {
            unregister_online(&s, a, id);
        }
        assert!(s.state.lock().unwrap().lobby.contains_key(&a));
        unregister_online(&s, a, 99);
        assert!(s.state.lock().unwrap().lobby.is_empty());
    }

    #[test]
    fn revoked_key_cannot_go_online() {
        let s = shared();
        let a = key();
        s.state.lock().unwrap().revoked.insert(a);
        let (tx, _rx) = mpsc::channel(1);
        let e = register_online(&s, a, "가".into(), 1, tx).unwrap_err();
        assert_eq!(e.0, ErrorCode::Revoked);
        assert!(s.state.lock().unwrap().lobby.is_empty());
    }

    #[test]
    fn revoking_removes_the_key_everywhere_and_is_written_once() {
        let file = temp_file("once");
        let s = shared_with(ServerConfig {
            revoked_file: Some(file.clone()),
            ..ServerConfig::default()
        });
        let lost = Identity::generate().unwrap();
        let friend = key();
        let (_, mut rx_lost) = enter(&s, "방", lost.public_key(), 1);
        let (_, mut rx_friend) = enter(&s, "방", friend, 2);
        let _alone = enter(&s, "혼자", lost.public_key(), 3);
        let mut rx_lobby = enter_lobby(&s, lost.public_key(), "가", 4);
        rx_lost.try_recv().unwrap(); // friend가 들어온 알림

        let cert = Revocation::create(&lost, 1);
        revoke(&s, &at_home(&s), &cert).unwrap();
        revoke(&s, &at_home(&s), &cert).unwrap();
        for rx in [&mut rx_lost, &mut rx_lobby] {
            assert_eq!(code(&rx.try_recv().ok()), Some(ErrorCode::Revoked));
        }
        assert_eq!(
            rx_friend.try_recv(),
            Ok(ServerMessage::PeerLeft {
                peer: lost.public_key()
            })
        );
        {
            let state = s.state.lock().unwrap();
            assert_eq!(state.rooms.keys().collect::<Vec<_>>(), ["방"]);
            assert_eq!(state.rooms["방"].keys().collect::<Vec<_>>(), [&friend]);
            assert!(state.lobby.is_empty());
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap().lines().count(), 1);
        assert_eq!(
            load_revoked(&file).unwrap(),
            HashSet::from([lost.public_key()])
        );

        let mut forged = Revocation::create(&Identity::generate().unwrap(), 1);
        forged.key = friend;
        assert!(revoke(&s, &at_home(&s), &forged).is_err());
        assert!(s.state.lock().unwrap().rooms["방"].contains_key(&friend));
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn broken_lines_in_the_revoked_file_are_skipped() {
        let file = temp_file("broken");
        assert!(
            load_revoked(&file).unwrap().is_empty(),
            "파일이 없으면 빈 목록"
        );
        let id = Identity::generate().unwrap();
        let cert = Revocation::create(&id, 1).to_text();
        std::fs::write(&file, format!("깨진 줄\n\n{cert}\n")).unwrap();
        assert_eq!(
            load_revoked(&file).unwrap(),
            HashSet::from([id.public_key()])
        );
        // 읽을 수 없는 것과 없는 것은 다르다: 폐기 목록 없이 서버가 뜨면 안 된다
        assert!(load_revoked(file.parent().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn relay_in_a_room_reaches_only_others_in_that_room() {
        let s = shared();
        let (a, b, c) = (key(), key(), key());
        let (_, mut rx_a) = enter(&s, "방", a, 1);
        let (_, mut rx_b) = enter(&s, "방", b, 2);
        let (_, mut rx_c) = enter(&s, "다른방", c, 3);
        rx_a.try_recv().unwrap(); // b가 들어온 알림
        let to = |to| ClientMessage::Relay {
            to,
            envelope: envelope(MAX_LOBBY_BYTES + 1),
        };
        assert_eq!(say(&s, Place::Room("방"), a, &to(b)), None);
        assert_eq!(
            rx_b.try_recv(),
            Ok(ServerMessage::Relay {
                from: a,
                envelope: envelope(MAX_LOBBY_BYTES + 1)
            })
        );
        for nobody in [a, c] {
            let r = say(&s, Place::Room("방"), a, &to(nobody));
            assert_eq!(code(&r), Some(ErrorCode::UnknownPeer));
        }
        assert!(rx_a.try_recv().is_err() && rx_c.try_recv().is_err());
    }

    #[test]
    fn relay_in_the_lobby_reaches_every_connection_but_has_a_size_limit() {
        let s = shared();
        let (a, b) = (key(), key());
        let mut rx = [enter_lobby(&s, b, "나", 1), enter_lobby(&s, b, "나", 2)];
        let msg = |len| ClientMessage::Relay {
            to: b,
            envelope: envelope(len),
        };
        assert_eq!(say(&s, Place::Lobby, a, &msg(MAX_LOBBY_BYTES)), None);
        for rx in &mut rx {
            assert!(matches!(
                rx.try_recv(),
                Ok(ServerMessage::Relay { from, .. }) if from == a
            ));
        }
        let r = say(&s, Place::Lobby, a, &msg(MAX_LOBBY_BYTES + 1));
        assert_eq!(code(&r), Some(ErrorCode::BadRequest));
        assert!(rx[0].try_recv().is_err());
    }

    #[test]
    fn find_needs_the_lobby_and_returns_at_most_eight_keys() {
        let s = shared();
        let me = key();
        let tag = Tag::of(&me);
        // 태그가 겹치는 키를 실제로 만들기는 어려우므로 로비에 바로 넣는다
        for i in 0..MAX_FOUND + 2 {
            s.state.lock().unwrap().lobby.insert(
                key(),
                Online {
                    nickname: "가".into(),
                    tag,
                    conns: vec![(i as u64, mpsc::channel(1).0)],
                },
            );
        }
        let find = |nickname: &str, tag| ClientMessage::Find {
            nickname: nickname.into(),
            tag,
        };
        let found = |msg: &ClientMessage| match say(&s, Place::Lobby, me, msg) {
            Some(ServerMessage::Found { keys, .. }) => keys.len(),
            other => panic!("{other:?}"),
        };
        assert_eq!(found(&find("가", tag)), MAX_FOUND);
        assert_eq!(found(&find("나", tag)), 0);
        assert_eq!(found(&find("가", Tag::of(&key()))), 0);
        let r = say(&s, Place::Room("방"), me, &find("가", tag));
        assert_eq!(code(&r), Some(ErrorCode::BadRequest));
    }

    #[test]
    fn finding_too_often_is_refused() {
        let s = shared();
        let me = key();
        let text = serde_json::to_string(&ClientMessage::Find {
            nickname: "가".into(),
            tag: Tag::of(&me),
        })
        .unwrap();
        let mut limit = RateLimit::new(0.0, 1.0);
        let seat = at_home(&s);
        let mut find = || handle_client_message(&s, &seat, Place::Lobby, me, &text, &mut limit);
        assert!(matches!(find(), Some(ServerMessage::Found { .. })));
        assert_eq!(code(&find()), Some(ErrorCode::RateLimited));
    }

    #[test]
    fn other_messages_after_entering() {
        let s = shared();
        let id = Identity::generate().unwrap();
        let me = id.public_key();
        let join = ClientMessage::Join {
            protocol: PROTOCOL_VERSION,
            room: "방".into(),
            peer: me,
            signature: String::new(),
        };
        let again = say(&s, Place::Room("방"), me, &join);
        assert_eq!(code(&again), Some(ErrorCode::BadRequest));
        let mut find = RateLimit::new(1.0, 1.0);
        let seat = at_home(&s);
        let junk = handle_client_message(&s, &seat, Place::Lobby, me, "{", &mut find);
        assert_eq!(code(&junk), Some(ErrorCode::BadRequest));
        // 들어와 있는 채로도 폐기 증명서를 낼 수 있다
        let mut revocation = Revocation::create(&id, 1);
        let r = say(
            &s,
            Place::Lobby,
            key(),
            &ClientMessage::Revoke {
                revocation: revocation.clone(),
            },
        );
        assert_eq!(r, Some(ServerMessage::Revoked { key: me }));
        revocation.key = key();
        let r = say(&s, Place::Lobby, me, &ClientMessage::Revoke { revocation });
        assert_eq!(code(&r), Some(ErrorCode::BadSignature));
    }

    #[test]
    fn server_in_the_app_serves_only_the_home_network() {
        let home = "192.168.0.10".parse().unwrap();
        let outside = "203.0.113.5".parse().unwrap();
        let open = ServerConfig::default();
        assert!(open.accepts(&home) && open.accepts(&outside));
        let local = ServerConfig {
            local_only: true,
            ..ServerConfig::default()
        };
        assert!(local.accepts(&home) && !local.accepts(&outside));
        // 찾기 질문은 서버를 어떻게 켰든 집 안에서 온 것만 답한다
        assert!(is_question(QUERY.as_slice(), &home));
        assert!(!is_question(QUERY.as_slice(), &outside));
        assert!(!is_question(b"hello", &home));
    }

    type Client = WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

    /// 이 컴퓨터 안에서 이어진 (앱 쪽, 서버 쪽 소켓). 서버 쪽은 아직 웹소켓 인사를 하지 않았다.
    async fn dial() -> (impl std::future::Future<Output = Client>, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = TcpStream::connect(addr).await.unwrap();
        let client = async move {
            let stream = tokio_tungstenite::MaybeTlsStream::Plain(stream);
            tokio_tungstenite::client_async(format!("ws://{addr}"), stream)
                .await
                .unwrap()
                .0
        };
        (client, listener.accept().await.unwrap().0)
    }

    #[tokio::test]
    async fn only_text_is_read_from_the_app() {
        let (client, stream) = dial().await;
        let (mut client, server) = tokio::join!(client, tokio_tungstenite::accept_async(stream));
        let mut server = server.unwrap();
        client.send(Message::Ping(vec![1].into())).await.unwrap();
        client.send(Message::text("가")).await.unwrap();
        assert_eq!(next_text(&mut server).await, Ok(Some("가".into())));
        client.send(Message::Binary(vec![1].into())).await.unwrap();
        client.send(Message::text("나")).await.unwrap();
        assert!(next_text(&mut server).await.is_err());
        client.close(None).await.unwrap();
        assert_eq!(next_text(&mut server).await, Ok(Some("나".into())));
        assert_eq!(next_text(&mut server).await, Ok(None));
    }

    #[tokio::test]
    async fn full_server_says_why() {
        let (client, stream) = dial().await;
        let (mut client, ()) = tokio::join!(client, reject_full(stream));
        let Some(Ok(Message::Text(text))) = client.next().await else {
            panic!("까닭을 알려 줘야 함");
        };
        let reply = serde_json::from_str(text.as_str()).ok();
        assert_eq!(code(&reply), Some(ErrorCode::ServerFull));
    }

    #[tokio::test]
    async fn only_real_questions_are_answered() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let task = tokio::spawn(answer_discovery(server, 7, "id".into()));
        let ask = || UdpSocket::bind("127.0.0.1:0");
        let (stranger, app) = (ask().await.unwrap(), ask().await.unwrap());
        stranger.send_to(b"hello", addr).await.unwrap();
        app.send_to(QUERY.as_slice(), addr).await.unwrap();
        let mut buf = [0u8; 256];
        let n = app.recv(&mut buf).await.unwrap();
        assert_eq!(Answer::from_bytes(&buf[..n]), Some(Answer::new(7, "id")));
        // 먼저 온 엉뚱한 패킷에 답했다면 이미 와 있다
        assert!(stranger.try_recv(&mut buf).is_err());
        task.abort();
    }
}
