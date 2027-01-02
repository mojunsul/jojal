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
use jojal_protocol::wire::{
    join_signing_bytes, ClientMessage, ErrorCode, IceServer, ServerMessage,
};
use jojal_protocol::{
    is_valid_room_name, Envelope, Identity, PublicKey, Revocation, SignalBody, SignedSignal,
    MAX_MESSAGE_BYTES, PROTOCOL_VERSION,
};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::call::IceServerConfig;

/// 서버에서 온 일.
#[derive(Debug, Clone)]
pub enum SignalingEvent {
    /// 새 피어가 방에 들어옴
    PeerJoined(PublicKey),
    /// 피어가 방에서 나감. `lost`면 서버와의 접속만 끊긴 것이라 통화는 이어져 있을 수 있다.
    PeerLeft { peer: PublicKey, lost: bool },
    /// 피어가 보낸 시그널 (서명 확인 완료)
    Signal {
        from: PublicKey,
        session: String,
        body: SignalBody,
    },
    /// 서버가 요청을 거절함 (예: 받는 사람이 이미 나감)
    ServerError { code: ErrorCode, message: String },
    /// 서버 연결이 끊겨 스스로 다시 들어가는 중 ([`SignalingClient::stay`]로 들어갔을 때만)
    Retrying(String),
    /// 방에 다시 들어감. 지금 방에 있는 피어들
    Rejoined(Vec<PublicKey>),
    /// 서버 연결이 끝남. 더는 아무것도 오지 않는다.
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
    /// 서버가 알려 준 STUN/TURN 서버
    pub ice: Vec<IceServerConfig>,
    /// 서버에서 오는 일
    pub events: mpsc::UnboundedReceiver<SignalingEvent>,
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// 서버에 접속해 challenge의 nonce까지 받는다.
pub(crate) async fn open(url: &str) -> Result<(Ws, String)> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async_tls_with_config(
            url,
            Some(config),
            true,
            Some(crate::tls::connector()),
        ),
    )
    .await
    .map_err(|_| anyhow!("시그널링 서버 접속 시간 초과: {url}"))?
    .with_context(|| format!("시그널링 서버에 접속할 수 없음: {url}"))?;
    match recv(&mut ws).await? {
        ServerMessage::Challenge { protocol, nonce } => {
            if protocol != PROTOCOL_VERSION {
                bail!("서버 프로토콜 {protocol}, 이 프로그램은 {PROTOCOL_VERSION}. 둘 중 하나를 업데이트해야 함");
            }
            Ok((ws, nonce))
        }
        other => bail!("서버 응답이 예상과 다름: {other:?}"),
    }
}

/// 잃어버린 기기의 키 폐기 증명서를 시그널링 서버에 올린다.
/// 서버는 그 키로 방에 들어오지 못하게 하고, 이미 방에 있으면 내보낸다.
pub async fn submit_revocation(url: &str, revocation: &Revocation) -> Result<()> {
    let (mut ws, _) = open(url).await?;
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

/// 이 간격으로 서버에 ping을 보낸다. 와이파이가 바뀌면 옛 접속은 오류 없이 조용해지기만 한다.
const PING_EVERY: Duration = Duration::from_secs(10);
/// 서버가 이만큼 조용하면 끊긴 것으로 본다.
const SILENCE: Duration = Duration::from_secs(25);

/// 서버와의 접속이 살아 있는지 보는 때.
#[derive(Clone, Copy)]
struct Watch {
    ping: Duration,
    silence: Duration,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            ping: PING_EVERY,
            silence: SILENCE,
        }
    }
}

/// 방에 들어가지 못한 까닭.
enum Refused {
    /// 다시 해도 들어갈 수 없음
    ForGood(anyhow::Error),
    /// 지금은 안 되지만 나중에는 될 수 있음
    ForNow(anyhow::Error),
}

impl Refused {
    fn why(self) -> anyhow::Error {
        match self {
            Self::ForGood(e) | Self::ForNow(e) => e,
        }
    }
}

/// 방 접속이 끝난 까닭.
enum End {
    /// 우리가 닫음
    Closed,
    /// 끊김. 다시 들어가 볼 만하다.
    Dropped(String),
    /// 오류는 없는데 너무 오래 조용함. 죽은 접속일 수도, 인터넷이 잠깐 끊긴 것일 수도 있다.
    Silent,
    /// 서버가 내보냄 (폐기된 키, 같은 키의 다른 접속이 자리를 대신함)
    Removed(String),
}

/// `attempt`번 실패한 뒤 다시 들어가기까지 쉬는 시간. `roll`은 0 이상 1 미만의 임의 값이다.
/// 서버가 다시 켜질 때 모두가 한꺼번에 몰리지 않게 저마다 다르게 쉰다.
fn rejoin_wait(attempt: u32, roll: f64) -> Duration {
    let most = Duration::from_secs(1 << attempt.min(3));
    most.mul_f64(0.5 + roll / 2.0)
}

/// 0 이상 1 미만의 임의 값.
fn roll() -> f64 {
    random_bytes::<2>().map_or(0.5, |b| f64::from(u16::from_be_bytes(b)) / 65536.0)
}

/// 방에 들어간다. `resume`은 끊긴 접속을 이어 가는 것인지.
async fn enter(
    url: &str,
    room: &str,
    identity: &Identity,
    resume: bool,
) -> Result<(Ws, Vec<PublicKey>, Vec<IceServer>), Refused> {
    // 1. challenge → join
    let (mut ws, nonce) = open(url).await.map_err(Refused::ForNow)?;
    let me = identity.public_key();
    let join = ClientMessage::Join {
        protocol: PROTOCOL_VERSION,
        room: room.to_owned(),
        peer: me,
        signature: identity.sign(&join_signing_bytes(&nonce, room, &me)),
        resume,
    };
    let text = serde_json::to_string(&join).expect("직렬화는 실패하지 않음");
    ws.send(Message::text(text))
        .await
        .context("입장 메시지 보내기 실패")
        .map_err(Refused::ForNow)?;

    // 2. welcome
    match recv(&mut ws).await.map_err(Refused::ForNow)? {
        ServerMessage::Welcome { peers, ice, .. } => Ok((ws, peers, ice)),
        ServerMessage::Error { code, message } => {
            let e = anyhow!("서버가 입장을 거절함 ({code:?}): {message}");
            Err(match code {
                ErrorCode::Revoked
                | ErrorCode::BadRoom
                | ErrorCode::BadSignature
                | ErrorCode::ProtocolMismatch => Refused::ForGood(e),
                _ => Refused::ForNow(e),
            })
        }
        other => Err(Refused::ForNow(anyhow!(
            "서버 응답이 예상과 다름: {other:?}"
        ))),
    }
}

/// 방 접속 하나를 끝날 때까지 돌린다. `first`는 이미 읽어 둔 메시지, `here`는 방에 있는 피어들이다.
async fn run_room(
    ws: &mut Ws,
    mut first: Option<Message>,
    here: &mut Vec<PublicKey>,
    out: &mut mpsc::UnboundedReceiver<ClientMessage>,
    events: &mpsc::UnboundedSender<SignalingEvent>,
    guard: &mut ReplayGuard,
    watch: Watch,
) -> End {
    let mut pace = Pacer::new(SEND_RATE, SEND_BURST);
    let mut ping = tokio::time::interval(watch.ping);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = tokio::time::Instant::now();
    loop {
        let wait = pace.wait(Instant::now());
        tokio::select! {
            _ = tokio::time::sleep_until(heard + watch.silence) => {
                return End::Silent;
            }
            _ = ping.tick() => {
                if let Err(e) = ws.send(Message::Ping(Vec::new().into())).await {
                    return End::Dropped(format!("보내기 실패: {e}"));
                }
            }
            // 서버의 초당 메시지 제한에 걸리면 그 메시지는 버려진다.
            // 8명 방에 들어가면 ICE 후보가 한꺼번에 수십 개 나오므로, 여기서 줄 세워 천천히 보낸다.
            _ = tokio::time::sleep(wait), if !wait.is_zero() => {}
            msg = out.recv(), if wait.is_zero() => {
                let Some(msg) = msg else {
                    let _ = ws.close(None).await;
                    return End::Closed;
                };
                pace.take(Instant::now());
                let text = serde_json::to_string(&msg).expect("직렬화는 실패하지 않음");
                if let Err(e) = ws.send(Message::text(text)).await {
                    return End::Dropped(format!("보내기 실패: {e}"));
                }
            }
            incoming = async {
                match first.take() {
                    Some(msg) => Some(Ok(msg)),
                    None => ws.next().await,
                }
            } => {
                let msg = match incoming {
                    None | Some(Ok(Message::Close(_))) => {
                        return End::Dropped("서버가 연결을 닫음".into())
                    }
                    Some(Err(e)) => return End::Dropped(format!("서버 연결 오류: {e}")),
                    Some(Ok(msg)) => msg,
                };
                heard = tokio::time::Instant::now();
                let Message::Text(msg) = msg else { continue };
                let msg: ServerMessage = match serde_json::from_str(msg.as_str()) {
                    Ok(m) => m,
                    Err(e) => {
                        log::warn!("서버 메시지 형식 오류: {e}");
                        continue;
                    }
                };
                let event = match msg {
                    ServerMessage::PeerJoined { peer } => {
                        here.retain(|p| *p != peer);
                        here.push(peer);
                        SignalingEvent::PeerJoined(peer)
                    }
                    ServerMessage::PeerLeft { peer, lost } => {
                        here.retain(|p| *p != peer);
                        SignalingEvent::PeerLeft { peer, lost }
                    }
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
                    // 방에 들어온 뒤에 오는 이 두 오류는 내보낸다는 뜻이다.
                    ServerMessage::Error {
                        code: ErrorCode::AlreadyJoined,
                        ..
                    } => return End::Removed("다른 기기에서 이 통화에 들어왔어요".into()),
                    ServerMessage::Error {
                        code: ErrorCode::Revoked,
                        ..
                    } => return End::Removed("폐기된 키예요".into()),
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
                if events.send(event).is_err() {
                    let _ = ws.close(None).await;
                    return End::Closed;
                }
            }
        }
    }
}

/// 방에 다시 들어간 결과.
enum Back {
    /// 새로 들어감. 지금 방에 있는 피어들
    New(Ws, Vec<PublicKey>),
    /// 조용하던 접속이 살아 있었음. 거기서 읽은 메시지
    Old(Ws, Message),
}

/// 될 때까지 방에 다시 들어간다. 다시 들어갈 수 없게 되었으면 그 까닭을, 아무도 듣지 않으면 `None`을 준다.
///
/// `old`는 조용해진 접속이다. 인터넷이 잠깐 끊긴 것이었다면 다시 살아난다. 옛 서버는 그 접속이 남아 있는
/// 동안 같은 키가 새로 들어오는 것을 거절하므로, 살아나면 그것을 이어 쓴다.
async fn rejoin(
    url: &str,
    room: &str,
    identity: &Identity,
    events: &mpsc::UnboundedSender<SignalingEvent>,
    mut old: Option<Ws>,
) -> Result<Back, Option<anyhow::Error>> {
    let mut attempt = 0;
    loop {
        let rest = tokio::time::sleep(rejoin_wait(attempt, roll()));
        tokio::pin!(rest);
        loop {
            let revived = async {
                match &mut old {
                    Some(ws) => ws.next().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = events.closed() => return Err(None),
                _ = &mut rest => break,
                heard = revived => match heard {
                    Some(Ok(msg)) if !msg.is_close() => {
                        return Ok(Back::Old(old.take().expect("방금 읽음"), msg));
                    }
                    _ => old = None,
                },
            }
        }
        let entered = tokio::select! {
            _ = events.closed() => return Err(None),
            entered = enter(url, room, identity, true) => entered,
        };
        match entered {
            Ok((ws, peers, _)) => return Ok(Back::New(ws, peers)),
            Err(Refused::ForGood(e)) => return Err(Some(e)),
            Err(Refused::ForNow(e)) => log::info!("방에 다시 들어가지 못함: {e:#}"),
        }
        attempt += 1;
    }
}

impl SignalingClient {
    /// 서버(`ws://호스트:포트`나 `wss://도메인`)에 접속해 `room` 방에 들어간다. 접속이 끊기면 끝난다.
    pub async fn connect(url: &str, room: &str, identity: Arc<Identity>) -> Result<Joined> {
        Self::start(url, room, identity, false, Watch::default()).await
    }

    /// [`connect`](Self::connect)처럼 들어가되, 접속이 끊기면 스스로 다시 들어간다 (#236).
    ///
    /// 이 클라이언트와 이벤트 통로는 그대로 쓸 수 있다. 끊긴 동안 보낸 시그널은 다시 들어간 뒤에 나간다.
    pub async fn stay(url: &str, room: &str, identity: Arc<Identity>) -> Result<Joined> {
        Self::start(url, room, identity, true, Watch::default()).await
    }

    async fn start(
        url: &str,
        room: &str,
        identity: Arc<Identity>,
        stay: bool,
        watch: Watch,
    ) -> Result<Joined> {
        if !is_valid_room_name(room) {
            bail!("방 이름은 글자, 숫자, -, _ 로 1~64자여야 함");
        }
        let (mut ws, peers, ice) = enter(url, room, &identity, false)
            .await
            .map_err(Refused::why)?;

        // 이후는 별도 태스크가 맡는다.
        let session = random_hex()?;
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ClientMessage>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<SignalingEvent>();
        // 다시 들어가도 이어 쓴다. 새로 만들면 지난 접속에서 본 봉투를 서버가 다시 보낼 수 있다.
        let mut guard = ReplayGuard::new(identity.public_key(), room);
        let place = (url.to_owned(), room.to_owned(), identity.clone());
        let mut here = peers.clone();
        tokio::spawn(async move {
            let (url, room, identity) = place;
            let mut first = None;
            let reason = loop {
                let end = run_room(
                    &mut ws,
                    first.take(),
                    &mut here,
                    &mut out_rx,
                    &ev_tx,
                    &mut guard,
                    watch,
                )
                .await;
                let (why, silent) = match end {
                    End::Closed => break "클라이언트가 닫음".to_owned(),
                    End::Removed(why) => break why,
                    End::Dropped(why) => (why, false),
                    End::Silent => ("서버가 응답하지 않음".to_owned(), true),
                };
                if !stay {
                    break why;
                }
                let _ = ev_tx.send(SignalingEvent::Retrying(why));
                let old = silent.then_some(ws);
                match rejoin(&url, &room, &identity, &ev_tx, old).await {
                    Ok(Back::New(again, peers)) => (ws, here) = (again, peers),
                    Ok(Back::Old(again, msg)) => (ws, first) = (again, Some(msg)),
                    Err(Some(e)) => break format!("{e:#}"),
                    Err(None) => break "클라이언트가 닫음".to_owned(),
                }
                let _ = ev_tx.send(SignalingEvent::Rejoined(here.clone()));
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
            ice: usable_ice(ice),
            events: ev_rx,
        })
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

    /// 서버 없이, 보낸 메시지를 바로 꺼내 볼 수 있는 클라이언트.
    #[cfg(test)]
    pub(crate) fn detached(
        identity: Arc<Identity>,
        room: &str,
    ) -> (Self, mpsc::UnboundedReceiver<ClientMessage>) {
        let (out, sent) = mpsc::unbounded_channel();
        let inner = Inner {
            identity,
            room: room.to_owned(),
            session: random_hex().unwrap(),
            seq: AtomicU64::new(0),
            out,
        };
        (
            Self {
                inner: Arc::new(inner),
            },
            sent,
        )
    }
}

/// 서버가 알려 준 STUN/TURN 서버 가운데 쓸 만한 것만 고른다. 서버를 믿지 않으므로, 이상한 주소나
/// 너무 많은 주소로 앱을 헤매게 하지 못하게 한다. (거짓 주소여도 통화를 엿듣지는 못한다.)
fn usable_ice(servers: Vec<IceServer>) -> Vec<IceServerConfig> {
    const MAX_SERVERS: usize = 4;
    const MAX_CHARS: usize = 256;
    let usable_url = |url: &String| {
        let rest = ["stun:", "stuns:", "turn:", "turns:"]
            .iter()
            .find_map(|scheme| url.strip_prefix(scheme));
        url.len() <= MAX_CHARS
            && rest.is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_graphic()))
    };
    servers
        .into_iter()
        .take(MAX_SERVERS)
        .filter(|s| s.username.len() <= MAX_CHARS && s.credential.len() <= MAX_CHARS)
        .map(|s| IceServerConfig {
            urls: s
                .urls
                .into_iter()
                .filter(usable_url)
                .take(MAX_SERVERS)
                .collect(),
            username: s.username,
            password: s.credential,
        })
        .filter(|s| !s.urls.is_empty())
        .collect()
}

/// 보내는 속도: 서버 기본 제한(초당 20개, 한 번에 100개)보다 조금 낮게 잡는다.
pub(crate) const SEND_RATE: f64 = 16.0;
pub(crate) const SEND_BURST: f64 = 80.0;

/// 토큰 통 방식으로 보내는 속도를 맞춘다.
pub(crate) struct Pacer {
    tokens: f64,
    rate: f64,
    burst: f64,
    last: Instant,
}

impl Pacer {
    pub(crate) fn new(rate: f64, burst: f64) -> Self {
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
    pub(crate) fn wait(&mut self, now: Instant) -> Duration {
        self.refill(now);
        if self.tokens >= 1.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64((1.0 - self.tokens) / self.rate)
        }
    }

    pub(crate) fn take(&mut self, now: Instant) {
        self.refill(now);
        self.tokens -= 1.0;
    }
}

pub(crate) fn random_hex() -> Result<String> {
    let bytes = random_bytes::<12>()?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) async fn recv<S>(ws: &mut S) -> Result<ServerMessage>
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
    fn only_sane_ice_servers_from_the_server_are_used() {
        let server = |urls: &[&str]| IceServer {
            urls: urls.iter().map(|u| u.to_string()).collect(),
            username: "u".into(),
            credential: "p".into(),
        };
        let ok = usable_ice(vec![server(&[
            "stun:a.example.com:3478",
            "turn:1.2.3.4:3478?transport=udp",
            "turns:[2001:db8::1]:5349",
        ])]);
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].urls.len(), 3);
        assert_eq!((&ok[0].username[..], &ok[0].password[..]), ("u", "p"));

        // 이상한 주소만 빼고, 남는 것이 없는 서버는 버린다.
        let long = format!("stun:{}", "a".repeat(300));
        let odd = [
            "",
            "stun:",
            "http://a",
            "file:///etc/passwd",
            "stun:a b",
            "stun:a\n",
            &long,
        ];
        assert!(usable_ice(vec![server(&odd)]).is_empty());
        let mixed = usable_ice(vec![server(&["http://a", "stun:a:1"])]);
        assert_eq!(mixed[0].urls, ["stun:a:1"]);

        // 많이 보내도 몇 개만 쓴다.
        let many = usable_ice(vec![server(&["stun:a:1"; 50]); 50]);
        assert!(many.len() <= 4 && many.iter().all(|s| s.urls.len() <= 4));

        // 너무 긴 비밀번호는 서버째 버린다.
        let mut bad = server(&["turn:a:1"]);
        bad.credential = "p".repeat(2000);
        assert!(usable_ice(vec![bad]).is_empty());
    }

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

    #[test]
    fn pacer_does_not_save_up_more_than_the_burst() {
        let start = Instant::now();
        let mut p = Pacer::new(10.0, 3.0);
        p.last = start;
        let later = start + Duration::from_secs(60);
        for _ in 0..3 {
            assert!(p.wait(later).is_zero());
            p.take(later);
        }
        assert_eq!(p.wait(later), Duration::from_millis(100));
        // 반만 찼으면 반만 기다린다
        assert_eq!(
            p.wait(later + Duration::from_millis(50)),
            Duration::from_millis(50)
        );
    }

    #[test]
    fn random_values_and_the_clock() {
        let (a, b) = (random_hex().unwrap(), random_hex().unwrap());
        assert_eq!(a.len(), 24);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        // 2020년 뒤의 밀리초
        assert!((1_577_836_800_000..10_000_000_000_000).contains(&now_ms()));
    }

    type Incoming = Result<Message, tokio_tungstenite::tungstenite::Error>;

    async fn read(messages: Vec<Incoming>) -> Result<ServerMessage> {
        recv(&mut futures_util::stream::iter(messages)).await
    }

    #[tokio::test]
    async fn server_reply_is_read_past_pings() {
        let peer = Identity::generate().unwrap().public_key();
        let text = serde_json::to_string(&ServerMessage::PeerLeft { peer, lost: false }).unwrap();
        let got = read(vec![
            Ok(Message::Ping(vec![1].into())),
            Ok(Message::text(text)),
        ])
        .await;
        assert_eq!(got.unwrap(), ServerMessage::PeerLeft { peer, lost: false });
        for end in [
            vec![],
            vec![Ok(Message::Close(None))],
            vec![Ok(Message::text("{"))],
            vec![Err(tokio_tungstenite::tungstenite::Error::ConnectionClosed)],
        ] {
            assert!(read(end).await.is_err());
        }
    }

    #[test]
    fn signals_are_signed_numbered_and_meant_for_one_person() {
        let me = Arc::new(Identity::generate().unwrap());
        let you = Identity::generate().unwrap().public_key();
        let (client, mut sent) = SignalingClient::detached(me.clone(), "방");
        let mut guard = ReplayGuard::new(you, "방");
        for expected in 1..=2 {
            client.send(you, SignalBody::Bye).unwrap();
            let ClientMessage::Relay { to, envelope } = sent.try_recv().unwrap() else {
                panic!("전달 메시지여야 함");
            };
            assert_eq!(to, you);
            let s = guard.open(&envelope, &me.public_key(), now_ms()).unwrap();
            assert_eq!(s.seq, expected);
            assert_eq!(s.session, client.inner.session);
            assert_eq!(s.body, SignalBody::Bye);
        }
        drop(sent);
        assert!(client.send(you, SignalBody::Bye).is_err());
    }

    #[tokio::test]
    async fn bad_room_name_is_refused_before_connecting() {
        let me = Arc::new(Identity::generate().unwrap());
        // 접속했다면 주소가 틀렸다는 다른 오류가 난다
        let e = match SignalingClient::connect("주소 아님", "빈 칸", me).await {
            Ok(_) => panic!("들어가면 안 됨"),
            Err(e) => e,
        };
        assert!(e.to_string().contains("방 이름"), "{e}");
    }

    /// 접속 하나에 정해진 말을 하는 가짜 서버. 첫 말은 접속하자마자, 다음 말은 하나 받을 때마다 한다.
    async fn fake_server(says: Vec<ServerMessage>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            for m in says {
                let text = serde_json::to_string(&m).unwrap();
                let _ = ws.send(Message::text(text)).await;
                let _ = ws.next().await;
            }
        });
        url
    }

    fn challenge(protocol: u32) -> ServerMessage {
        ServerMessage::Challenge {
            protocol,
            nonce: "n".into(),
        }
    }

    #[tokio::test]
    async fn server_of_another_version_is_refused() {
        let url = fake_server(vec![challenge(PROTOCOL_VERSION)]).await;
        assert_eq!(open(&url).await.unwrap().1, "n");
        let url = fake_server(vec![challenge(PROTOCOL_VERSION + 1)]).await;
        let e = open(&url).await.unwrap_err().to_string();
        assert!(e.contains("업데이트"), "{e}");
        let url = fake_server(vec![ServerMessage::PeerLeft {
            peer: Identity::generate().unwrap().public_key(),
            lost: false,
        }])
        .await;
        assert!(open(&url).await.is_err());
    }

    #[tokio::test]
    async fn revocation_counts_only_when_the_server_took_that_key() {
        let lost = Identity::generate().unwrap();
        let other = Identity::generate().unwrap().public_key();
        let revocation = Revocation::create(&lost, now_ms());
        let hello = challenge(PROTOCOL_VERSION);
        let took = |key| ServerMessage::Revoked { key };
        let url = fake_server(vec![hello.clone(), took(revocation.key)]).await;
        submit_revocation(&url, &revocation).await.unwrap();
        let url = fake_server(vec![hello.clone(), took(other)]).await;
        assert!(submit_revocation(&url, &revocation).await.is_err());
        let refused = ServerMessage::Error {
            code: ErrorCode::BadSignature,
            message: "서명이 틀림".into(),
        };
        let url = fake_server(vec![hello, refused]).await;
        let e = submit_revocation(&url, &revocation).await.unwrap_err();
        assert!(e.to_string().contains("서명이 틀림"), "{e}");
    }

    #[tokio::test]
    async fn revoked_key_cannot_enter_a_room_any_more() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(jojal_signaling::serve(listener, Default::default()));
        let lost = Arc::new(Identity::generate().unwrap());
        let joined = SignalingClient::connect(&url, "room", lost.clone()).await;
        assert!(joined.is_ok());
        let revocation = Revocation::create(&lost, now_ms());
        submit_revocation(&url, &revocation).await.unwrap();
        assert!(SignalingClient::connect(&url, "room", lost).await.is_err());
    }

    #[test]
    fn rejoining_waits_longer_each_time_and_not_all_at_once() {
        let secs = |attempt, roll| rejoin_wait(attempt, roll).as_secs_f64();
        // 점점 길게, 그래도 8초를 넘지 않는다
        let longest: Vec<f64> = (0..6).map(|a| secs(a, 1.0)).collect();
        assert_eq!(longest, [1.0, 2.0, 4.0, 8.0, 8.0, 8.0]);
        assert_eq!(secs(u32::MAX, 1.0), 8.0);
        // 저마다 다르게, 그래도 바로 두드리지는 않는다
        for attempt in 0..6 {
            assert_eq!(secs(attempt, 0.0), longest[attempt as usize] / 2.0);
        }
        let rolls: std::collections::HashSet<u64> = (0..20).map(|_| roll().to_bits()).collect();
        assert!(rolls.len() > 10, "임의 값이어야 함");
        assert!((0..20).all(|_| (0.0..1.0).contains(&roll())));
    }

    /// 앱이 1초에 몇 번씩 두드리지 않고, 서버보다 먼저 알아챈다.
    #[test]
    fn a_dead_connection_is_noticed_before_the_server_gives_up() {
        let (w, server) = (Watch::default(), jojal_signaling::ServerConfig::default());
        assert!(w.silence >= w.ping * 2, "ping 하나를 놓쳤다고 끊지 않는다");
        assert!(w.silence < server.idle_timeout);
    }

    type Events = mpsc::UnboundedReceiver<SignalingEvent>;

    async fn next(events: &mut Events) -> SignalingEvent {
        tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .expect("소식이 없음")
            .expect("통로가 닫힘")
    }

    fn new_id() -> Arc<Identity> {
        Arc::new(Identity::generate().unwrap())
    }

    /// `addr`에 서버를 켠다. 바로 앞의 서버가 막 꺼졌으면 자리가 날 때까지 기다린다.
    async fn serve_at(addr: &str) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
        let listener = loop {
            match tokio::net::TcpListener::bind(addr).await {
                Ok(l) => break l,
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        };
        let addr = listener.local_addr().unwrap().to_string();
        let server = tokio::spawn(jojal_signaling::serve(listener, Default::default()));
        (addr, server)
    }

    /// 서버가 껐다 켜져도 같은 클라이언트로 서로 시그널을 주고받는다.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_rejoins_by_itself_after_the_server_restarts() {
        let (addr, server) = serve_at("127.0.0.1:0").await;
        let url = format!("ws://{addr}");
        let (a, b) = (new_id(), new_id());
        let (ka, kb) = (a.public_key(), b.public_key());
        let mut a = SignalingClient::stay(&url, "room", a).await.unwrap();
        let mut b = SignalingClient::stay(&url, "room", b).await.unwrap();
        assert!(matches!(next(&mut a.events).await, SignalingEvent::PeerJoined(k) if k == kb));
        let session = |ev| match ev {
            SignalingEvent::Signal { from, session, .. } => (from, session),
            other => panic!("시그널이어야 함: {other:?}"),
        };
        a.client.send(kb, SignalBody::Bye).unwrap();
        let before = session(next(&mut b.events).await);

        server.abort();
        for j in [&mut a, &mut b] {
            assert!(matches!(
                next(&mut j.events).await,
                SignalingEvent::Retrying(_)
            ));
        }
        let _server = serve_at(&addr).await;
        // 먼저 온 쪽은 빈 방을, 나중에 온 쪽은 먼저 온 쪽을 본다
        let mut seen = vec![];
        for j in [&mut a, &mut b] {
            let SignalingEvent::Rejoined(peers) = next(&mut j.events).await else {
                panic!("다시 들어가야 함");
            };
            seen.push(peers);
        }
        let first = if seen[0].is_empty() { &mut a } else { &mut b };
        assert!(matches!(
            next(&mut first.events).await,
            SignalingEvent::PeerJoined(_)
        ));
        seen.sort();
        assert_eq!(seen[0], []);
        assert!(seen[1] == [ka] || seen[1] == [kb], "{seen:?}");

        // 세션이 그대로라, 상대는 같은 통화의 시그널로 받는다
        a.client.send(kb, SignalBody::Bye).unwrap();
        assert_eq!(session(next(&mut b.events).await), before);
    }

    /// 들어오게는 해 주고 그 뒤로 아무 말도 하지 않는 서버. 몇 번 들어왔는지와 이어 가는 것이었는지 센다.
    async fn mute_server() -> (String, mpsc::UnboundedReceiver<bool>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut kept = vec![];
            while let Ok((tcp, _)) = listener.accept().await {
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let say = |m: &ServerMessage| Message::text(serde_json::to_string(m).unwrap());
                let _ = ws.send(say(&challenge(PROTOCOL_VERSION))).await;
                let Some(Ok(Message::Text(text))) = ws.next().await else {
                    continue;
                };
                let Ok(ClientMessage::Join { resume, room, .. }) = serde_json::from_str(&text)
                else {
                    panic!("입장이어야 함");
                };
                let welcome = ServerMessage::Welcome {
                    room,
                    peers: vec![],
                    ice: vec![],
                };
                let _ = ws.send(say(&welcome)).await;
                let _ = tx.send(resume);
                kept.push(ws);
            }
        });
        (url, rx)
    }

    /// 와이파이가 바뀌면 옛 접속은 오류 없이 조용해지기만 한다.
    #[tokio::test]
    async fn a_silent_server_is_left_and_entered_again() {
        let (url, mut entries) = mute_server().await;
        let watch = Watch {
            ping: Duration::from_millis(100),
            silence: Duration::from_millis(300),
        };
        let j = SignalingClient::start(&url, "room", new_id(), true, watch).await;
        let mut j = j.unwrap();
        assert_eq!(entries.recv().await, Some(false));
        assert!(matches!(
            next(&mut j.events).await,
            SignalingEvent::Retrying(_)
        ));
        assert!(matches!(
            next(&mut j.events).await,
            SignalingEvent::Rejoined(_)
        ));
        assert_eq!(
            entries.recv().await,
            Some(true),
            "이어 가는 접속이라고 적는다"
        );

        // 통화가 끝났으면 더 두드리지 않는다
        assert!(matches!(
            next(&mut j.events).await,
            SignalingEvent::Retrying(_)
        ));
        drop(j);
        while entries.try_recv().is_ok() {}
        let more = tokio::time::timeout(Duration::from_millis(1500), entries.recv());
        assert!(more.await.is_err(), "끝난 통화가 방에 다시 들어감");
    }

    /// 같은 키를 새로 받아 주지 않는 옛 서버. 첫 접속은 `quiet` 동안 조용하다가 살아난다.
    async fn old_server(quiet: Duration, news: PublicKey) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let say = |m: &ServerMessage| Message::text(serde_json::to_string(m).unwrap());
            let mut first = true;
            while let Ok((tcp, _)) = listener.accept().await {
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let _ = ws.send(say(&challenge(PROTOCOL_VERSION))).await;
                let _ = ws.next().await;
                if !std::mem::take(&mut first) {
                    let refusal = ServerMessage::Error {
                        code: ErrorCode::AlreadyJoined,
                        message: String::new(),
                    };
                    let _ = ws.send(say(&refusal)).await;
                    continue;
                }
                let welcome = ServerMessage::Welcome {
                    room: "room".into(),
                    peers: vec![],
                    ice: vec![],
                };
                let _ = ws.send(say(&welcome)).await;
                tokio::spawn(async move {
                    tokio::time::sleep(quiet).await;
                    let _ = ws
                        .send(say(&ServerMessage::PeerJoined { peer: news }))
                        .await;
                    while ws.next().await.is_some() {}
                });
            }
        });
        url
    }

    /// 인터넷이 잠깐 끊겼다 이어지면 옛 접속도 살아난다. 옛 서버는 그동안 새 접속을 거절하므로 그것을 쓴다.
    #[tokio::test]
    async fn a_silent_connection_that_wakes_up_is_used_again() {
        let news = new_id().public_key();
        let url = old_server(Duration::from_secs(2), news).await;
        let watch = Watch {
            ping: Duration::from_millis(100),
            silence: Duration::from_millis(300),
        };
        let j = SignalingClient::start(&url, "room", new_id(), true, watch).await;
        let mut j = j.unwrap();
        assert!(matches!(
            next(&mut j.events).await,
            SignalingEvent::Retrying(_)
        ));
        let started = Instant::now();
        assert!(matches!(next(&mut j.events).await, SignalingEvent::Rejoined(p) if p.is_empty()));
        assert!(
            started.elapsed() > Duration::from_secs(1),
            "거절당한 것을 들어간 것으로 봄"
        );
        // 깨어나며 읽은 메시지를 잃지 않는다
        assert!(matches!(next(&mut j.events).await, SignalingEvent::PeerJoined(p) if p == news));
        // ping에도 답하므로 그대로 쓴다
        let news = tokio::time::timeout(Duration::from_secs(1), j.events.recv()).await;
        assert!(news.is_err(), "{news:?}");
    }

    /// ping에 답하는 서버는 할 말이 없어도 살아 있는 것이다.
    #[tokio::test]
    async fn a_quiet_but_living_server_is_kept() {
        let (addr, _server) = serve_at("127.0.0.1:0").await;
        let watch = Watch {
            ping: Duration::from_millis(50),
            silence: Duration::from_millis(400),
        };
        let url = format!("ws://{addr}");
        let j = SignalingClient::start(&url, "room", new_id(), true, watch).await;
        let mut j = j.unwrap();
        let news = tokio::time::timeout(Duration::from_millis(1500), j.events.recv()).await;
        assert!(news.is_err(), "{news:?}");
    }

    /// 같은 키로 두 기기가 들어오면 나중 것만 남고, 서로 밀어내기를 되풀이하지 않는다.
    #[tokio::test]
    async fn two_devices_with_one_key_do_not_push_each_other_out() {
        let (addr, _server) = serve_at("127.0.0.1:0").await;
        let (url, me) = (format!("ws://{addr}"), new_id());
        let mut old = SignalingClient::stay(&url, "room", me.clone())
            .await
            .unwrap();
        let mut new = SignalingClient::stay(&url, "room", me).await.unwrap();
        let end = next(&mut old.events).await;
        assert!(matches!(&end, SignalingEvent::Disconnected(why) if why.contains("다른 기기")));
        let news = tokio::time::timeout(Duration::from_secs(2), new.events.recv()).await;
        assert!(
            news.is_err(),
            "나중에 들어온 쪽은 아무 일도 없어야 함: {news:?}"
        );
    }

    #[tokio::test]
    async fn a_revoked_key_does_not_come_back() {
        let (addr, _server) = serve_at("127.0.0.1:0").await;
        let (url, me) = (format!("ws://{addr}"), new_id());
        let mut j = SignalingClient::stay(&url, "room", me.clone())
            .await
            .unwrap();
        submit_revocation(&url, &Revocation::create(&me, now_ms()))
            .await
            .unwrap();
        let end = next(&mut j.events).await;
        assert!(matches!(&end, SignalingEvent::Disconnected(why) if why.contains("폐기")));
    }

    /// 친구별 대화가 쓰는 접속은 전처럼 한 번 끊기면 끝난다.
    #[tokio::test]
    async fn a_plain_connection_ends_when_it_drops() {
        let (addr, server) = serve_at("127.0.0.1:0").await;
        let url = format!("ws://{addr}");
        let mut j = SignalingClient::connect(&url, "room", new_id())
            .await
            .unwrap();
        server.abort();
        assert!(matches!(
            next(&mut j.events).await,
            SignalingEvent::Disconnected(_)
        ));
        assert!(j.events.recv().await.is_none());
    }
}
