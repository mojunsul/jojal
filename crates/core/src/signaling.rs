//! 시그널링 서버 클라이언트.
//!
//! 서버에 접속해 방에 들어가고, 같은 방의 피어와 서명된 시그널(SDP, ICE 후보)을 주고받는다.
//! 받은 시그널은 서명, 받는 사람, 방, 시각, 재전송 여부를 모두 확인한 뒤에만 넘겨준다.
//! 친구인지 아닌지는 이 모듈이 아니라 통화 엔진([`crate::call`])이 판단한다.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use jojal_protocol::envelope::ReplayGuard;
use jojal_protocol::identity::random_bytes;
use jojal_protocol::wire::{join_signing_bytes, ClientMessage, ErrorCode, ServerMessage};
use jojal_protocol::{
    is_valid_room_name, Envelope, Identity, PublicKey, Revocation, SignalBody, SignedSignal,
    MAX_MESSAGE_BYTES, PROTOCOL_VERSION,
};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;

/// 서버에서 온 일.
#[derive(Debug, Clone)]
pub enum SignalingEvent {
    /// 새 피어가 방에 들어옴
    PeerJoined(PublicKey),
    /// 피어가 방에서 나감
    PeerLeft(PublicKey),
    /// 피어가 보낸 시그널 (서명 확인 완료)
    Signal {
        from: PublicKey,
        session: String,
        body: SignalBody,
    },
    /// 서버가 요청을 거절함 (예: 받는 사람이 이미 나감)
    ServerError { code: ErrorCode, message: String },
    /// 서버 연결이 끊김
    Disconnected(String),
}

/// 서버에 연결된 클라이언트. 복제해서 여러 곳(ICE 콜백 등)에서 보낼 수 있다.
#[derive(Clone)]
pub struct SignalingClient {
    inner: Arc<Inner>,
}

struct Inner {
    identity: Arc<Identity>,
    room: String,
    session: String,
    seq: AtomicU64,
    out: mpsc::UnboundedSender<ClientMessage>,
}

/// 접속 결과.
pub struct Joined {
    /// 보내기용 클라이언트
    pub client: SignalingClient,
    /// 내가 들어가기 전부터 방에 있던 피어들
    pub peers: Vec<PublicKey>,
    /// 서버에서 오는 일
    pub events: mpsc::UnboundedReceiver<SignalingEvent>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 잃어버린 기기의 키 폐기 증명서를 시그널링 서버에 올린다.
/// 서버는 그 키로 방에 들어오지 못하게 하고, 이미 방에 있으면 내보낸다.
pub async fn submit_revocation(url: &str, revocation: &Revocation) -> Result<()> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async_with_config(url, Some(config), true),
    )
    .await
    .map_err(|_| anyhow!("시그널링 서버 접속 시간 초과: {url}"))?
    .with_context(|| format!("시그널링 서버에 접속할 수 없음: {url}"))?;
    match recv(&mut ws).await? {
        ServerMessage::Challenge { .. } => {}
        other => bail!("서버 응답이 예상과 다름: {other:?}"),
    }
    let msg = ClientMessage::Revoke {
        revocation: revocation.clone(),
    };
    ws.send(Message::text(serde_json::to_string(&msg)?))
        .await
        .context("폐기 요청 보내기 실패")?;
    let reply = recv(&mut ws).await?;
    let _ = ws.close(None).await;
    match reply {
        ServerMessage::Revoked { key } if key == revocation.key => Ok(()),
        ServerMessage::Error { code, message } => {
            bail!("서버가 폐기를 거절함 ({code:?}): {message}")
        }
        other => bail!("서버 응답이 예상과 다름: {other:?}"),
    }
}

impl SignalingClient {
    /// 서버(`ws://호스트:포트`)에 접속해 `room` 방에 들어간다.
    pub async fn connect(url: &str, room: &str, identity: Arc<Identity>) -> Result<Joined> {
        if !is_valid_room_name(room) {
            bail!("방 이름은 글자, 숫자, -, _ 로 1~64자여야 함");
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_MESSAGE_BYTES));
        let (mut ws, _) = tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async_with_config(url, Some(config), true),
        )
        .await
        .map_err(|_| anyhow!("시그널링 서버 접속 시간 초과: {url}"))?
        .with_context(|| format!("시그널링 서버에 접속할 수 없음: {url}"))?;

        // 1. challenge → join
        let nonce = match recv(&mut ws).await? {
            ServerMessage::Challenge { protocol, nonce } => {
                if protocol != PROTOCOL_VERSION {
                    bail!("서버 프로토콜 {protocol}, 이 프로그램은 {PROTOCOL_VERSION}. 둘 중 하나를 업데이트해야 함");
                }
                nonce
            }
            other => bail!("서버 응답이 예상과 다름: {other:?}"),
        };
        let me = identity.public_key();
        let join = ClientMessage::Join {
            protocol: PROTOCOL_VERSION,
            room: room.to_owned(),
            peer: me,
            signature: identity.sign(&join_signing_bytes(&nonce, room, &me)),
        };
        ws.send(Message::text(serde_json::to_string(&join)?))
            .await
            .context("입장 메시지 보내기 실패")?;

        // 2. welcome
        let peers = match recv(&mut ws).await? {
            ServerMessage::Welcome { peers, .. } => peers,
            ServerMessage::Error { code, message } => {
                bail!("서버가 입장을 거절함 ({code:?}): {message}")
            }
            other => bail!("서버 응답이 예상과 다름: {other:?}"),
        };

        // 3. 이후는 별도 태스크가 맡는다.
        let session = base64_session()?;
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ClientMessage>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<SignalingEvent>();
        let mut guard = ReplayGuard::new(me, room);
        tokio::spawn(async move {
            let mut pace = Pacer::new(SEND_RATE, SEND_BURST);
            let reason = loop {
                let wait = pace.wait(Instant::now());
                tokio::select! {
                    // 서버의 초당 메시지 제한에 걸리면 그 메시지는 버려진다.
                    // 8명 방에 들어가면 ICE 후보가 한꺼번에 수십 개 나오므로, 여기서 줄 세워 천천히 보낸다.
                    _ = tokio::time::sleep(wait), if !wait.is_zero() => {}
                    out = out_rx.recv(), if wait.is_zero() => {
                        let Some(out) = out else {
                            let _ = ws.close(None).await;
                            break "클라이언트가 닫음".to_owned();
                        };
                        pace.take(Instant::now());
                        let text = serde_json::to_string(&out).expect("직렬화는 실패하지 않음");
                        if let Err(e) = ws.send(Message::text(text)).await {
                            break format!("보내기 실패: {e}");
                        }
                    }
                    incoming = ws.next() => {
                        let msg = match incoming {
                            None => break "서버가 연결을 닫음".to_owned(),
                            Some(Err(e)) => break format!("서버 연결 오류: {e}"),
                            Some(Ok(Message::Text(t))) => t,
                            Some(Ok(Message::Close(_))) => break "서버가 연결을 닫음".to_owned(),
                            Some(Ok(_)) => continue,
                        };
                        let msg: ServerMessage = match serde_json::from_str(msg.as_str()) {
                            Ok(m) => m,
                            Err(e) => {
                                log::warn!("서버 메시지 형식 오류: {e}");
                                continue;
                            }
                        };
                        let event = match msg {
                            ServerMessage::PeerJoined { peer } => SignalingEvent::PeerJoined(peer),
                            ServerMessage::PeerLeft { peer } => SignalingEvent::PeerLeft(peer),
                            ServerMessage::Relay { from, envelope } => {
                                match guard.open(&envelope, &from, now_ms()) {
                                    Ok(SignedSignal { from, session, body, .. }) => {
                                        SignalingEvent::Signal { from, session, body }
                                    }
                                    Err(e) => {
                                        log::warn!("{} 의 시그널을 버림: {e}", from.short());
                                        continue;
                                    }
                                }
                            }
                            ServerMessage::Error { code, message } => {
                                log::warn!("시그널링 서버 오류 {code:?}: {message}");
                                SignalingEvent::ServerError { code, message }
                            }
                            ServerMessage::Challenge { .. }
                            | ServerMessage::Welcome { .. }
                            | ServerMessage::Online { .. }
                            | ServerMessage::Found { .. }
                            | ServerMessage::Revoked { .. } => continue,
                        };
                        if ev_tx.send(event).is_err() {
                            let _ = ws.close(None).await;
                            break "클라이언트가 닫음".to_owned();
                        }
                    }
                }
            };
            let _ = ev_tx.send(SignalingEvent::Disconnected(reason));
        });

        Ok(Joined {
            client: SignalingClient {
                inner: Arc::new(Inner {
                    identity,
                    room: room.to_owned(),
                    session,
                    seq: AtomicU64::new(0),
                    out: out_tx,
                }),
            },
            peers,
            events: ev_rx,
        })
    }

    /// 내 공개키.
    pub fn me(&self) -> PublicKey {
        self.inner.identity.public_key()
    }

    /// 이번 실행의 세션 값.
    pub fn session(&self) -> &str {
        &self.inner.session
    }

    /// `to`에게 시그널을 서명해서 보낸다.
    pub fn send(&self, to: PublicKey, body: SignalBody) -> Result<()> {
        let inner = &self.inner;
        let signal = SignedSignal {
            from: inner.identity.public_key(),
            to,
            room: inner.room.clone(),
            session: inner.session.clone(),
            seq: inner.seq.fetch_add(1, Ordering::SeqCst) + 1,
            sent_at_ms: now_ms(),
            body,
        };
        let envelope = Envelope::seal(&inner.identity, &signal);
        inner
            .out
            .send(ClientMessage::Relay { to, envelope })
            .map_err(|_| anyhow!("시그널링 연결이 끊김"))
    }
}

/// 보내는 속도: 서버 기본 제한(초당 20개, 한 번에 100개)보다 조금 낮게 잡는다.
const SEND_RATE: f64 = 16.0;
const SEND_BURST: f64 = 80.0;

/// 토큰 통 방식으로 보내는 속도를 맞춘다.
struct Pacer {
    tokens: f64,
    rate: f64,
    burst: f64,
    last: Instant,
}

impl Pacer {
    fn new(rate: f64, burst: f64) -> Self {
        Self {
            tokens: burst,
            rate,
            burst,
            last: Instant::now(),
        }
    }

    fn refill(&mut self, now: Instant) {
        let gained = now.saturating_duration_since(self.last).as_secs_f64() * self.rate;
        self.tokens = (self.tokens + gained).min(self.burst);
        self.last = now;
    }

    /// 지금 하나를 보내려면 얼마나 기다려야 하는지 (0이면 바로 보내도 됨).
    fn wait(&mut self, now: Instant) -> Duration {
        self.refill(now);
        if self.tokens >= 1.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64((1.0 - self.tokens) / self.rate)
        }
    }

    fn take(&mut self, now: Instant) {
        self.refill(now);
        self.tokens -= 1.0;
    }
}

fn base64_session() -> Result<String> {
    let bytes = random_bytes::<12>()?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

async fn recv<S>(ws: &mut S) -> Result<ServerMessage>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .map_err(|_| anyhow!("서버 응답 시간 초과"))?
            .ok_or_else(|| anyhow!("서버가 연결을 닫음"))??;
        match msg {
            Message::Text(t) => return Ok(serde_json::from_str(t.as_str())?),
            Message::Close(_) => bail!("서버가 연결을 닫음"),
            _ => continue,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacer_allows_burst_then_spaces_messages() {
        let start = Instant::now();
        let mut p = Pacer::new(10.0, 3.0);
        for _ in 0..3 {
            assert!(p.wait(start).is_zero());
            p.take(start);
        }
        let wait = p.wait(start);
        assert!(wait > Duration::from_millis(90) && wait <= Duration::from_millis(100));
        // 0.1초 지나면 하나 더 보낼 수 있다.
        assert!(p.wait(start + Duration::from_millis(101)).is_zero());
    }
}
