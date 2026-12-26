//! Jojal 시그널링 서버.
//!
//! 하는 일은 두 가지뿐이다.
//! 1. 같은 방에 누가 있는지 알려준다.
//! 2. 피어끼리 주고받는 서명된 봉투(SDP, ICE 후보)를 받는 사람에게 그대로 전달한다.
//!
//! 통화 음성은 서버를 거치지 않는다. 봉투는 보낸 사람이 서명했기 때문에 서버가 내용을 바꾸면
//! 받는 쪽에서 바로 알아챈다. 그래서 서버가 해킹당해도 통화를 가로챌 수는 없고,
//! 서버가 아는 것은 "어느 공개키가 어느 방에 언제 들어왔는지"뿐이다.
//!
//! 집 서버 PC에서 가볍게 돌리도록 접속 수, 메시지 크기, 메시지 속도에 상한을 둔다.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use jojal_protocol::identity::random_bytes;
use jojal_protocol::wire::{join_signing_bytes, ClientMessage, ErrorCode, ServerMessage};
use jojal_protocol::{
    is_valid_room_name, PublicKey, MAX_MESSAGE_BYTES, MAX_ROOM_PEERS, PROTOCOL_VERSION,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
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

#[derive(Default)]
struct State {
    rooms: HashMap<String, HashMap<PublicKey, Member>>,
    /// 다음 입장 순번
    next_join: u64,
}

struct Shared {
    config: ServerConfig,
    state: Mutex<State>,
    connections: AtomicUsize,
    next_conn_id: AtomicU64,
}

/// 이미 열어 둔 `listener`로 서버를 돌린다. 오류가 나지 않는 한 끝나지 않는다.
pub async fn serve(listener: TcpListener, config: ServerConfig) -> std::io::Result<()> {
    let shared = Arc::new(Shared {
        config,
        state: Mutex::new(State::default()),
        connections: AtomicUsize::new(0),
        next_conn_id: AtomicU64::new(1),
    });
    loop {
        let (stream, addr) = listener.accept().await?;
        let shared = shared.clone();
        let current = shared.connections.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(async move {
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
        run_member(&shared, &mut ws, &mut rx, &room, peer).await
    }
    .await;

    // 4. 정리
    unregister(&shared, &room, peer, conn_id);
    log::info!("{addr}: {} 가 방 '{room}'에서 나감", peer.short());
    result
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

async fn run_member(
    shared: &Shared,
    ws: &mut WebSocketStream<TcpStream>,
    rx: &mut mpsc::Receiver<ServerMessage>,
    room: &str,
    me: PublicKey,
) -> Result<(), String> {
    let cfg = &shared.config;
    let mut ping = tokio::time::interval(cfg.ping_interval);
    ping.tick().await;
    let mut limit = RateLimit::new(cfg.messages_per_second, cfg.message_burst);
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
                let reply = handle_client_message(shared, room, me, text.as_str());
                if let Some(reply) = reply {
                    send(ws, &reply).await.map_err(|e| e.to_string())?;
                }
            }
        }
    }
}

fn handle_client_message(
    shared: &Shared,
    room: &str,
    me: PublicKey,
    text: &str,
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
        ClientMessage::Join { .. } => Some(error(ErrorCode::BadRequest, "이미 입장함")),
        ClientMessage::Relay { to, envelope } => {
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
}
