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

impl SignalingClient {
    /// 서버(`ws://호스트:포트`나 `wss://도메인`)에 접속해 `room` 방에 들어간다.
    pub async fn connect(url: &str, room: &str, identity: Arc<Identity>) -> Result<Joined> {
        if !is_valid_room_name(room) {
            bail!("방 이름은 글자, 숫자, -, _ 로 1~64자여야 함");
        }
        // 1. challenge → join
        let (mut ws, nonce) = open(url).await?;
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
        let (peers, ice) = match recv(&mut ws).await? {
            ServerMessage::Welcome { peers, ice, .. } => (peers, usable_ice(ice)),
            ServerMessage::Error { code, message } => {
                bail!("서버가 입장을 거절함 ({code:?}): {message}")
            }
            other => bail!("서버 응답이 예상과 다름: {other:?}"),
        };

        // 3. 이후는 별도 태스크가 맡는다.
        let session = random_hex()?;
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
            ice,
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
        let text = serde_json::to_string(&ServerMessage::PeerLeft { peer }).unwrap();
        let got = read(vec![
            Ok(Message::Ping(vec![1].into())),
            Ok(Message::text(text)),
        ])
        .await;
        assert_eq!(got.unwrap(), ServerMessage::PeerLeft { peer });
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
}
