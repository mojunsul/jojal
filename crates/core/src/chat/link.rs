//! 대화를 주고받는 두 컴퓨터 사이의 직접 연결 (WebRTC 데이터 채널).
//!
//! 통화와 같은 방법으로 잇는다: 아무도 모르는 임의의 방에 둘이 들어가 서명된 SDP와 ICE 후보를
//! 주고받고, 이어지면 방에서 나온다. 말은 이 연결로만 가고, DTLS로 암호화되어 서버를 지나지 않는다.
//! 소리와 화면은 없어서 마이크 권한도 필요 없다.
//!
//! 연결은 보낼 말이 있을 때만 열고, 한동안 말이 없으면 닫는다 ([`super::talks`]).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use jojal_protocol::{Identity, PublicKey, SignalBody};
use libwebrtc::data_channel::{DataChannel, DataChannelInit, DataChannelState};
use libwebrtc::ice_candidate::IceCandidate;
use libwebrtc::peer_connection::{OfferOptions, PeerConnection, PeerConnectionState};
use libwebrtc::peer_connection_factory::{IceServer, PeerConnectionFactory, RtcConfiguration};
use libwebrtc::session_description::{SdpType, SessionDescription};
use tokio::sync::mpsc;

use crate::signaling::{SignalingClient, SignalingEvent};

/// 이 시간 안에 이어지지 않으면 그만둔다.
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
/// 이어진 뒤에도 더 좋은 길을 찾는 후보가 올 수 있어 방에 잠깐 더 머문다.
const LINGER: Duration = Duration::from_secs(3);
/// 원격 SDP보다 먼저 온 ICE 후보를 들고 있을 최대 개수.
const MAX_EARLY: usize = 100;

/// 이을 상대와 방.
#[derive(Clone)]
pub(super) struct Plan {
    /// 연결을 가리키는 번호. 이미 버린 연결에서 늦게 온 소식을 가려낸다.
    pub id: u64,
    pub friend: PublicKey,
    pub room: String,
    /// 내가 제안하는지 (먼저 말을 건 쪽)
    pub offerer: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum LinkEvent {
    Open,
    Frame(Vec<u8>),
    Closed(String),
}

pub(super) type LinkEvents = mpsc::UnboundedSender<(u64, LinkEvent)>;

/// 연결을 시작한다. 돌려준 입구에 넣은 것을 보내고, 입구를 버리면 연결을 닫는다.
pub(super) fn open(
    identity: Arc<Identity>,
    server: String,
    plan: Plan,
    events: LinkEvents,
) -> mpsc::UnboundedSender<Vec<u8>> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let id = plan.id;
        let reason = match run(identity, &server, plan, rx, &events).await {
            Ok(()) => "연결을 닫음".to_owned(),
            Err(e) => format!("{e:#}"),
        };
        let _ = events.send((id, LinkEvent::Closed(reason)));
    });
    tx
}

enum PcEvent {
    Candidate(IceCandidate),
    State(PeerConnectionState),
    Channel(DataChannelState),
    Data(Vec<u8>),
}

/// 끝나면 (버려질 때도) 연결을 닫는다.
struct Closing(PeerConnection);

impl Drop for Closing {
    fn drop(&mut self) {
        self.0.close();
    }
}

async fn run(
    identity: Arc<Identity>,
    server: &str,
    plan: Plan,
    mut out: mpsc::UnboundedReceiver<Vec<u8>>,
    events: &LinkEvents,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + OPEN_TIMEOUT;
    let joined = tokio::select! {
        joined = SignalingClient::connect(server, &plan.room, identity) => joined?,
        () = closed(&mut out) => return Ok(()),
    };
    let mut signals = joined.events;
    let mut client = Some(joined.client);
    let send = |client: &Option<SignalingClient>, body| match client {
        Some(c) => c.send(plan.friend, body),
        None => Ok(()),
    };

    let factory = PeerConnectionFactory::default();
    let mut config = RtcConfiguration::default();
    config.ice_servers = joined
        .ice
        .into_iter()
        .map(|s| IceServer {
            urls: s.urls,
            username: s.username,
            password: s.password,
        })
        .collect();
    let pc = factory
        .create_peer_connection(config)
        .map_err(|e| anyhow!("연결 만들기 실패: {e:?}"))?;
    let pc = Closing(pc);
    let (pc_tx, mut pc_rx) = mpsc::unbounded_channel();
    let channel = attach(&pc.0, &pc_tx)?;

    let mut is_open = false;
    let mut offered = false;
    let mut described = false;
    let mut early: Vec<IceCandidate> = vec![];
    let mut linger = None;
    let mut friend_is_here = joined.peers.contains(&plan.friend);
    loop {
        if plan.offerer && friend_is_here && !offered {
            offered = true;
            let offer =
                pc.0.create_offer(OfferOptions::default())
                    .await
                    .map_err(|e| anyhow!("제안 만들기 실패: {e:?}"))?;
            set_local(&pc.0, offer.clone()).await?;
            let body = SignalBody::Offer {
                sdp: offer.to_string(),
                prefer: None,
            };
            send(&client, body)?;
        }
        tokio::select! {
            () = tokio::time::sleep_until(deadline), if !is_open => {
                bail!("시간 안에 이어지지 않음");
            }
            () = tokio::time::sleep_until(linger.unwrap_or(deadline)), if linger.is_some() => {
                linger = None;
                client = None;
            }
            bytes = out.recv() => {
                let Some(bytes) = bytes else { return Ok(()) };
                channel
                    .send(&bytes, true)
                    .map_err(|e| anyhow!("보내기 실패: {e:?}"))?;
            }
            Some(ev) = pc_rx.recv() => match ev {
                PcEvent::Candidate(c) => {
                    let body = SignalBody::Candidate {
                        mid: c.sdp_mid(),
                        mline_index: c.sdp_mline_index(),
                        candidate: c.candidate(),
                    };
                    send(&client, body)?;
                }
                PcEvent::State(PeerConnectionState::Failed) => bail!("직접 연결 실패"),
                PcEvent::State(PeerConnectionState::Closed) => return Ok(()),
                PcEvent::State(_) => {}
                PcEvent::Channel(DataChannelState::Open) if !is_open => {
                    is_open = true;
                    linger = Some(tokio::time::Instant::now() + LINGER);
                    let _ = events.send((plan.id, LinkEvent::Open));
                }
                PcEvent::Channel(DataChannelState::Closed) => return Ok(()),
                PcEvent::Channel(_) => {}
                PcEvent::Data(bytes) => {
                    let _ = events.send((plan.id, LinkEvent::Frame(bytes)));
                }
            },
            signal = signals.recv(), if client.is_some() => match signal {
                Some(SignalingEvent::PeerJoined(who)) => {
                    friend_is_here |= who == plan.friend;
                }
                // 방 이름을 알아낸 다른 사람의 시그널은 버린다.
                Some(SignalingEvent::Signal { from, body, .. }) if from == plan.friend => {
                    match body {
                        SignalBody::Offer { sdp, .. } if !plan.offerer && !described => {
                            set_remote(&pc.0, &sdp, SdpType::Offer).await?;
                            described = true;
                            let answer = pc
                                .0
                                .create_answer(Default::default())
                                .await
                                .map_err(|e| anyhow!("응답 만들기 실패: {e:?}"))?;
                            set_local(&pc.0, answer.clone()).await?;
                            send(&client, SignalBody::Answer { sdp: answer.to_string() })?;
                        }
                        SignalBody::Answer { sdp } if plan.offerer && offered && !described => {
                            set_remote(&pc.0, &sdp, SdpType::Answer).await?;
                            described = true;
                        }
                        SignalBody::Candidate { mid, mline_index, candidate } => {
                            match IceCandidate::parse(&mid, mline_index, &candidate) {
                                Ok(c) if early.len() < MAX_EARLY => early.push(c),
                                Ok(_) => log::warn!("ICE 후보가 너무 많아 버림"),
                                Err(e) => log::warn!("ICE 후보 형식 오류: {e:?}"),
                            }
                        }
                        _ => {}
                    }
                    if described {
                        for c in early.drain(..) {
                            if let Err(e) = pc.0.add_ice_candidate(c).await {
                                log::warn!("ICE 후보 추가 실패: {e:?}");
                            }
                        }
                    }
                }
                Some(SignalingEvent::Disconnected(reason)) if !is_open => bail!("{reason}"),
                Some(SignalingEvent::Disconnected(_)) | None => client = None,
                Some(_) => {}
            },
        }
    }
}

/// 입구를 버릴 때까지 기다린다. 이어지기 전에는 아무것도 넣지 않는다.
async fn closed(out: &mut mpsc::UnboundedReceiver<Vec<u8>>) {
    while out.recv().await.is_some() {}
}

/// 콜백을 붙이고 데이터 채널을 만든다. 두 쪽이 같은 번호로 각자 만드는 채널이라 첫 말을 놓치지 않는다.
fn attach(pc: &PeerConnection, tx: &mpsc::UnboundedSender<PcEvent>) -> Result<DataChannel> {
    let t = tx.clone();
    pc.on_ice_candidate(Some(Box::new(move |c| {
        let _ = t.send(PcEvent::Candidate(c));
    })));
    let t = tx.clone();
    pc.on_connection_state_change(Some(Box::new(move |state| {
        let _ = t.send(PcEvent::State(state));
    })));
    let channel = pc
        .create_data_channel(
            "jojal-talk",
            DataChannelInit {
                negotiated: true,
                id: 1,
                ..DataChannelInit::default()
            },
        )
        .map_err(|e| anyhow!("데이터 채널 만들기 실패: {e:?}"))?;
    let t = tx.clone();
    channel.on_message(Some(Box::new(move |buf| {
        let _ = t.send(PcEvent::Data(buf.data.to_vec()));
    })));
    let t = tx.clone();
    channel.on_state_change(Some(Box::new(move |state| {
        let _ = t.send(PcEvent::Channel(state));
    })));
    Ok(channel)
}

async fn set_local(pc: &PeerConnection, sdp: SessionDescription) -> Result<()> {
    pc.set_local_description(sdp)
        .await
        .map_err(|e| anyhow!("내 SDP 설정 실패: {e:?}"))
}

async fn set_remote(pc: &PeerConnection, sdp: &str, kind: SdpType) -> Result<()> {
    let sdp =
        SessionDescription::parse(sdp, kind).map_err(|e| anyhow!("상대 SDP 형식 오류: {e:?}"))?;
    pc.set_remote_description(sdp)
        .await
        .map_err(|e| anyhow!("상대 SDP 설정 실패: {e:?}"))
}
