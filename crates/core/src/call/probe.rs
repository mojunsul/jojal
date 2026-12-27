//! 포워더 후보의 업로드를 짧게 재기 (M5).
//!
//! 혼잡 제어는 실제로 보내 본 만큼만 알아서, 화면을 공유해 본 적 없는 참가자의 업로드는 "대략" 값으로
//! 낮게 나온다. 공유하는 사람의 업로드가 모자라 포워더가 필요한데 후보들의 업로드가 대략 값뿐이면,
//! 공유하는 사람이 후보에게 한 명씩 차례로 "재 보자"고 부탁한다. 후보는 따로 둔 데이터 채널로 2MB를
//! 공유하는 사람에게 보내고, 공유하는 사람이 받은 속도를 재서 알려 준다. 후보는 그 값을 "잰 값"으로
//! 모두에게 알린다. (받는 쪽이 재므로 상대의 내려받기 속도에도 묶이지만, 포워더가 넘길 길도 같다.)

use std::time::{Duration, Instant};

use libwebrtc::data_channel::{DataChannel, DataChannelInit, DataChannelState};
use libwebrtc::peer_connection::PeerConnection;

use super::{Engine, PcEvent, Viewer};
use crate::relay::{UplinkBasis, HEADROOM};
use crate::share::ControlMessage;
use jojal_protocol::PublicKey;

pub(super) const PROBE_LABEL: &str = "jojal-probe";
/// 재기용 데이터 채널 번호 (제어 채널 100 다음)
pub(super) const PROBE_CHANNEL_ID: i32 = 101;
/// 한 번에 보내는 양
const PROBE_BYTES: u64 = 2 * 1024 * 1024;
const CHUNK: usize = 16 * 1024;
/// 보내는 쪽 버퍼를 이만큼 넘게 쌓지 않는다.
const MAX_BUFFERED: u64 = 512 * 1024;
/// 처음 이만큼은 속도를 재지 않는다 (SCTP가 속도를 올리는 동안).
const WARMUP_FRACTION: u64 = 4;
/// 재기를 부탁하고 이만큼 지나도 끝나지 않으면 다음 후보로.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
/// 후보는 이보다 자주 재지 않는다.
const PROBE_MIN_GAP: Duration = Duration::from_secs(30);

/// 공유하는 사람 쪽: 받는 중인 재기.
pub(super) struct ProbeRx {
    expected: u64,
    got: u64,
    /// 몸풀기를 지난 시각과 그때까지 받은 양
    mark: Option<(Instant, u64)>,
}

impl ProbeRx {
    /// 조각을 센다. 다 받았으면 잰 속도(bps)를 준다. 너무 짧아 잴 수 없었으면 0.
    fn add(&mut self, now: Instant, len: usize) -> Option<f64> {
        self.got += len as u64;
        if self.mark.is_none() && self.got >= self.expected / WARMUP_FRACTION {
            self.mark = Some((now, self.got));
        }
        if self.got < self.expected {
            return None;
        }
        Some(match self.mark {
            Some((at, base)) if now > at => {
                (self.got - base) as f64 * 8.0 / now.duration_since(at).as_secs_f64()
            }
            _ => 0.0,
        })
    }
}

/// 공유하는 사람의 업로드로는 모두에게 보낼 수 없어 포워더가 필요한지.
fn needs_forwarder(sharer_bps: u64, need_bps: u64, viewers: usize) -> bool {
    let slots = (sharer_bps as f64 / (need_bps.max(1) as f64 * HEADROOM)).floor() as usize;
    viewers >= 2 && slots < viewers
}

impl Engine {
    /// 연결마다 재기용 채널을 연다 (제어 채널처럼 두 쪽이 같은 번호로 각자 만든다).
    pub(super) fn open_probe_channel(&mut self, peer: &PublicKey, pc: &PeerConnection) {
        let dc = match pc.create_data_channel(
            PROBE_LABEL,
            DataChannelInit {
                negotiated: true,
                id: PROBE_CHANNEL_ID,
                ..DataChannelInit::default()
            },
        ) {
            Ok(dc) => dc,
            Err(e) => {
                log::warn!("재기 채널 만들기 실패: {e:?}");
                return;
            }
        };
        let Some(s) = self.sessions.get_mut(peer) else {
            return;
        };
        let generation = s.generation;
        let tx = self.pc_tx.clone();
        dc.on_message(Some(Box::new(move |buf| {
            let _ = tx.send((generation, PcEvent::ProbeData(buf.data.len())));
        })));
        s.probe_channel = Some(dc);
    }

    // ───────────── 공유하는 사람 ─────────────

    /// 포워더가 필요한데 후보의 업로드가 대략 값뿐이면, 한 명씩 재 달라고 부탁한다.
    pub(super) fn maybe_probe(
        &mut self,
        sharer_bps: u64,
        need_bps: u64,
        viewers: &[Viewer<PublicKey>],
    ) {
        if !needs_forwarder(sharer_bps, need_bps, viewers.len()) {
            return;
        }
        let now = Instant::now();
        if let Some((peer, at)) = self.probing {
            if now.duration_since(at) < PROBE_TIMEOUT && self.sessions.contains_key(&peer) {
                return;
            }
            log::debug!("{} 업로드 재기가 끝나지 않아 다음으로", peer.short());
            if let Some(s) = self.sessions.get_mut(&peer) {
                s.probe_rx = None;
            }
            self.probing = None;
        }
        let candidate = viewers
            .iter()
            .filter(|v| v.can_forward && !v.turn_to_sharer && !self.probed.contains(&v.key))
            .filter_map(|v| v.uplink.map(|u| (v.key, u)))
            .filter(|(_, u)| u.basis == UplinkBasis::Rough)
            .max_by_key(|(k, u)| (u.bps, std::cmp::Reverse(*k)))
            .map(|(k, _)| k);
        let Some(peer) = candidate else { return };
        log::info!("포워더 후보 {}에게 업로드를 재 달라고 함", peer.short());
        self.probed.insert(peer);
        self.probing = Some((peer, now));
        self.send_control(&peer, &ControlMessage::ProbeRequest);
    }

    /// 후보가 곧 보낼 양을 알려 옴.
    pub(super) fn on_probe_start(&mut self, peer: PublicKey, bytes: u64) {
        if self.probing.map(|(p, _)| p) != Some(peer) {
            return;
        }
        if let Some(s) = self.sessions.get_mut(&peer) {
            s.probe_rx = Some(ProbeRx {
                expected: bytes.min(PROBE_BYTES),
                got: 0,
                mark: None,
            });
        }
    }

    /// 재기용 채널로 받은 조각.
    pub(super) fn on_probe_data(&mut self, peer: PublicKey, len: usize) {
        let Some(s) = self.sessions.get_mut(&peer) else {
            return;
        };
        let Some(rx) = s.probe_rx.as_mut() else {
            return;
        };
        let Some(bps) = rx.add(Instant::now(), len) else {
            return;
        };
        s.probe_rx = None;
        self.probing = None;
        if bps <= 0.0 {
            return;
        }
        let bps = bps as u64;
        log::info!(
            "{} 업로드 {:.1}Mbps (재 봄)",
            peer.short(),
            bps as f64 / 1e6
        );
        self.send_control(&peer, &ControlMessage::ProbeResult { bps });
        // 후보가 다시 알려 주기 전에도 바로 쓴다.
        let relayed = self.peer_uplinks.get(&peer).is_some_and(|u| u.relayed);
        self.peer_uplinks.insert(
            peer,
            crate::relay::Uplink {
                bps,
                basis: UplinkBasis::Measured,
                relayed,
            },
        );
        self.replan();
    }

    // ───────────── 후보 ─────────────

    /// 공유 중인 친구가 업로드를 재 달라고 함: 2MB를 보낸다.
    pub(super) fn on_probe_request(&mut self, peer: PublicKey) {
        if !self.remote_sharing.contains(&peer) {
            return;
        }
        let now = Instant::now();
        if self
            .last_probe
            .is_some_and(|(_, at)| now.duration_since(at) < PROBE_MIN_GAP)
        {
            log::debug!("업로드를 방금 재서 이번 부탁은 건너뜀");
            return;
        }
        let Some(dc) = self
            .sessions
            .get(&peer)
            .and_then(|s| s.probe_channel.clone())
            .filter(|dc| dc.state() == DataChannelState::Open)
        else {
            return;
        };
        self.last_probe = Some((peer, now));
        self.send_control(&peer, &ControlMessage::ProbeStart { bytes: PROBE_BYTES });
        tokio::spawn(send_probe(dc));
    }

    /// 공유하는 사람이 잰 내 업로드.
    pub(super) fn on_probe_result(&mut self, peer: PublicKey, bps: u64) {
        let ours = self.last_probe.is_some_and(|(p, at)| {
            p == peer && at.elapsed() < PROBE_TIMEOUT + Duration::from_secs(5)
        });
        if !ours {
            return;
        }
        let now = Instant::now();
        self.uplink.probed(now, bps as f64);
        // 바로 모두에게 알린다.
        self.announced_uplink = None;
    }
}

async fn send_probe(dc: DataChannel) {
    let chunk = vec![0u8; CHUNK];
    let mut sent = 0u64;
    while sent < PROBE_BYTES {
        while dc.buffered_amount() > MAX_BUFFERED {
            if dc.state() != DataChannelState::Open {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        if dc.send(&chunk, true).is_err() {
            return;
        }
        sent += CHUNK as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarder_is_needed_only_when_upload_is_short_for_two_or_more() {
        // 한 명에게 3Mbps면 여유를 두어 3.75Mbps가 든다
        let needs = |sharer, viewers| needs_forwarder(sharer, 3_000_000, viewers);
        assert!(!needs(7_500_000, 2));
        assert!(needs(7_499_999, 2));
        assert!(!needs(7_500_000, 1) && !needs(0, 1) && !needs(0, 0));
        assert!(needs(7_500_000, 3));
        assert!(
            !needs_forwarder(10, 0, 2),
            "필요한 양을 모르면(0) 나누다 멈추지 않는다"
        );
    }

    #[test]
    fn speed_is_measured_after_the_warm_up() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let rx = || ProbeRx {
            expected: 4000,
            got: 0,
            mark: None,
        };
        let mut a = rx();
        assert_eq!(a.add(t0, 999), None);
        assert_eq!(a.add(at(50), 1), None, "여기서부터 잰다");
        assert_eq!(a.add(at(150), 2999), None);
        // 3000바이트를 200ms에 받았다
        let bps = a.add(at(250), 1).unwrap();
        assert!((bps - 120_000.0).abs() < 0.01, "{bps}");
        // 한꺼번에 와서 시간이 흐르지 않았으면 잴 수 없다
        assert_eq!(rx().add(t0, 4000), Some(0.0));
    }
}
