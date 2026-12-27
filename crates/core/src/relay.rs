//! 화면 공유 포워딩(M5) 중 전달 방식과 상관없는 부분: 내 업로드 재기와 포워딩 참가자 고르기.
//!
//! 공유하는 사람의 업로드가 시청자 모두에게 따로 보내기에 모자라면, 업로드가 가장 넉넉한
//! 참가자 한 명이 받은 화면을 다른 시청자에게 대신 보낸다(포워딩). 서버 PC는 영상을 중계하지 않는다.
//!
//! 여기서는 누가 맡을지만 정한다. 실제로 화면을 넘겨 보내는 일은 아직 하지 않는다.
//!
//! ## 업로드를 재는 방법
//!
//! 연결마다 libwebrtc 혼잡 제어가 잰 "보낼 수 있는 양"(`availableOutgoingBitrate`)과 실제로 보낸 양을
//! 2초마다 읽는다. 혼잡 제어는 실제로 보내 본 만큼만 알기 때문에, 영상을 보내지 않을 때 값은
//! 실제 회선보다 훨씬 낮게 나온다. 그래서 값마다 근거를 붙인다.
//!
//! - [`UplinkBasis::Set`]: 사용자가 직접 정한 값 (`ShareSettings::upload_bps`)
//! - [`UplinkBasis::Measured`]: 영상을 보내는 동안(200kbps 넘게) 잰 값
//! - [`UplinkBasis::Rough`]: 소리와 채팅만 오갈 때 잰 값 (실제보다 낮을 수 있다)
//!
//! 한 번 잰 큰 값은 바로 버리지 않고 1분에 걸쳐 천천히 줄인다. 공유를 멈춘 뒤에도 잠시 쓸 수 있게.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// 업로드 값의 근거.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UplinkBasis {
    /// 소리와 채팅만 오갈 때 잰 값
    #[default]
    Rough,
    /// 영상을 보내는 동안 잰 값
    Measured,
    /// 사용자가 직접 정한 값
    Set,
}

impl UplinkBasis {
    pub fn label(self) -> &'static str {
        match self {
            UplinkBasis::Rough => "대략",
            UplinkBasis::Measured => "잰 값",
            UplinkBasis::Set => "직접 정함",
        }
    }
}

/// 참가자 한 명의 업로드 (서로 제어 채널로 알려 준다).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Uplink {
    /// 보낼 수 있는 양 (bps)
    pub bps: u64,
    pub basis: UplinkBasis,
    /// 연결 중 하나라도 TURN 중계를 타는지. 이런 참가자는 포워딩을 맡기지 않는다.
    pub relayed: bool,
}

impl Uplink {
    /// 예: "12.3Mbps (잰 값)", "TURN" 표시 포함.
    pub fn line(&self) -> String {
        format!(
            "{:.1}Mbps ({}){}",
            self.bps as f64 / 1e6,
            self.basis.label(),
            if self.relayed { ", TURN 중계" } else { "" }
        )
    }
}

/// 이만큼 넘게 보내고 있으면 영상이 나가는 중으로 보고 혼잡 제어 값을 믿는다.
/// 소리(Opus)와 채팅은 많아야 150kbps쯤이다. 화면 공유는 화면이 거의 안 움직이거나 CPU가 모자라면
/// 1Mbps보다 훨씬 적게 보낼 수 있어서 문턱을 낮게 잡는다.
const MEASURED_MIN_SEND_BPS: f64 = 200_000.0;
/// 잰 큰 값이 반으로 줄어드는 시간
const PEAK_HALF_LIFE: Duration = Duration::from_secs(30);

/// 연결 하나에서 2초마다 읽은 값.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LinkSample {
    /// 혼잡 제어가 잰 보낼 수 있는 양 (bps, 모르면 0)
    pub available_bps: f64,
    /// 지난번 뒤로 실제로 보낸 양 (bps)
    pub sent_bps: f64,
    /// 이 연결이 TURN 중계를 타는지
    pub relayed: bool,
    /// 이 연결로 화면을 보내는데 대역폭이 모자라 화질을 낮추고 있는지
    pub video_limited: bool,
}

/// 내 업로드를 잰다.
#[derive(Debug, Default)]
pub struct UplinkMeter {
    /// 사용자가 정한 값
    fixed: Option<u64>,
    /// 지금까지 잰 가장 큰 값 (시간이 지나면 줄어든다)
    peak: Option<(f64, UplinkBasis, Instant)>,
    relayed: bool,
}

impl UplinkMeter {
    pub fn new(fixed: Option<u64>) -> Self {
        Self {
            fixed,
            ..Default::default()
        }
    }

    /// 연결마다 읽은 값을 넣는다.
    pub fn update(&mut self, now: Instant, links: &[LinkSample]) {
        self.relayed = links.iter().any(|l| l.relayed);
        if links.is_empty() {
            return;
        }
        // 회선 하나를 연결들이 나눠 쓰므로 합이 회선에 가깝다. 혼잡 제어가 아직 모르는 연결은
        // 실제로 보낸 양이라도 센다.
        let available: f64 = links.iter().map(|l| l.available_bps.max(l.sent_bps)).sum();
        let sent: f64 = links.iter().map(|l| l.sent_bps).sum();
        let basis = if sent >= MEASURED_MIN_SEND_BPS {
            UplinkBasis::Measured
        } else {
            UplinkBasis::Rough
        };
        let current = self.decayed(now);
        let replace = match current {
            None => true,
            // 잰 값이 대략 값보다 믿을 만하다. 같은 근거면 큰 값을 남긴다.
            Some((bps, b)) => basis > b || (basis == b && available >= bps),
        };
        if replace && available > 0.0 {
            self.peak = Some((available, basis, now));
        }
    }

    fn decayed(&self, now: Instant) -> Option<(f64, UplinkBasis)> {
        let (bps, basis, at) = self.peak?;
        let age = now.saturating_duration_since(at).as_secs_f64();
        let factor = 0.5f64.powf(age / PEAK_HALF_LIFE.as_secs_f64());
        let bps = bps * factor;
        // 잰 값도 2분이 지나면 대략 값으로 본다.
        let basis = if basis == UplinkBasis::Measured && age > 120.0 {
            UplinkBasis::Rough
        } else {
            basis
        };
        Some((bps, basis))
    }

    /// 짧게 재 본 값(상대가 받은 속도)을 넣는다. 지금 값보다 믿을 만하거나 크면 바꾼다.
    pub fn probed(&mut self, now: Instant, bps: f64) {
        let replace = match self.decayed(now) {
            None => true,
            Some((cur, basis)) => basis < UplinkBasis::Measured || bps >= cur,
        };
        if replace && bps > 0.0 {
            self.peak = Some((bps, UplinkBasis::Measured, now));
        }
    }

    /// 지금 알리는 내 업로드. 잰 것이 없으면 `None`.
    pub fn current(&self, now: Instant) -> Option<Uplink> {
        if let Some(bps) = self.fixed {
            return Some(Uplink {
                bps,
                basis: UplinkBasis::Set,
                relayed: self.relayed,
            });
        }
        let (bps, basis) = self.decayed(now)?;
        Some(Uplink {
            bps: bps as u64,
            basis,
            relayed: self.relayed,
        })
    }
}

/// 새 값을 다시 알릴 만큼 바뀌었는지 (근거나 TURN 여부가 바뀌거나 20% 넘게 바뀜).
pub fn worth_announcing(old: Option<&Uplink>, new: &Uplink) -> bool {
    let Some(old) = old else { return true };
    if old.basis != new.basis || old.relayed != new.relayed {
        return true;
    }
    let (a, b) = (old.bps as f64, new.bps as f64);
    (a - b).abs() > a.max(1.0) * 0.2
}

/// 시청자 한 명에게 한 줄을 보내는 데 필요한 양을 이만큼 넉넉히 본다.
pub(crate) const HEADROOM: f64 = 1.25;

/// 화면을 누가 누구에게 보낼지.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayPlan<K> {
    /// 공유하는 사람이 모두에게 직접 보낸다.
    Direct,
    /// `forwarder`가 받은 화면을 `via`에게 대신 보낸다. 나머지는 공유하는 사람이 직접 보낸다.
    Forward {
        forwarder: K,
        via: Vec<K>,
        /// 포워딩을 써도 업로드가 모자라 화질이 낮아질 수 있다.
        short: bool,
    },
}

impl<K> RelayPlan<K> {
    pub fn forwarder(&self) -> Option<&K> {
        match self {
            RelayPlan::Direct => None,
            RelayPlan::Forward { forwarder, .. } => Some(forwarder),
        }
    }
}

/// 시청자 한 명.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewer<K> {
    pub key: K,
    /// 이 시청자가 알려 준 업로드 (아직 모르면 `None`)
    pub uplink: Option<Uplink>,
    /// 포워딩을 맡길 수 있는지 (자기 화면을 공유 중이면 안 된다)
    pub can_forward: bool,
    /// 공유하는 사람과 TURN 중계(서버 PC)로만 이어졌는지
    pub turn_to_sharer: bool,
    /// 이 시청자가 TURN 중계로만 이어진 다른 참가자들 (이 시청자가 알려 준 것)
    pub turn_peers: Vec<K>,
}

/// 두 시청자가 TURN 없이 직접 이어졌는지 (둘 중 한쪽이라도 TURN이라고 알렸으면 아님).
fn direct_between<K: PartialEq>(a: &Viewer<K>, b: &Viewer<K>) -> bool {
    !a.turn_peers.contains(&b.key) && !b.turn_peers.contains(&a.key)
}

/// 지금 상태만 보고 정한다.
///
/// 포워딩을 쓰는 까닭은 둘이다.
/// - 공유하는 사람의 업로드로 시청자 모두에게 보낼 수 없을 때.
/// - 공유하는 사람과 TURN으로만 이어진 시청자가 있을 때. 서버 PC 회선을 아끼려고, 그 시청자와 직접
///   이어진 참가자가 대신 보낸다 (#60). 직접 이어진 참가자가 없으면 TURN으로 받는다.
///
/// 포워더는 공유하는 사람과 직접 이어지고 업로드가 가장 넉넉한 시청자다. 직접 정한 값과 잰 값을
/// 대략 값보다 먼저 본다. 공유하는 사람은 포워더와 직접 이어지지 않은 시청자를 꼭 맡고, 업로드가 남으면
/// TURN을 타지 않는 시청자를 더 맡는다. 나머지는 포워더가 맡는다. 맡길 사람이 없으면 [`RelayPlan::Direct`].
pub fn plan<K: Clone + Ord>(
    sharer_bps: u64,
    need_per_viewer_bps: u64,
    viewers: &[Viewer<K>],
) -> RelayPlan<K> {
    let need = (need_per_viewer_bps.max(1) as f64) * HEADROOM;
    let slots = |bps: u64| (bps as f64 / need).floor() as usize;
    let sharer_slots = slots(sharer_bps);
    let short_of_upload = sharer_slots < viewers.len();
    let any_turn = viewers.iter().any(|v| v.turn_to_sharer);
    if viewers.len() < 2 || (!short_of_upload && !any_turn) {
        return RelayPlan::Direct;
    }
    let pick = |measured_only: bool| {
        viewers
            .iter()
            .filter(|v| v.can_forward && !v.turn_to_sharer)
            .filter_map(|v| v.uplink.map(|u| (v, u)))
            .filter(|(_, u)| slots(u.bps) >= 1 && (!measured_only || u.basis != UplinkBasis::Rough))
            // 업로드는 넉넉하고 TURN 때문에만 쓰는 경우에는 TURN 시청자와 직접 이어진 사람이어야 한다.
            .filter(|(v, _)| {
                short_of_upload
                    || viewers
                        .iter()
                        .any(|t| t.turn_to_sharer && t.key != v.key && direct_between(v, t))
            })
            .max_by(|(a, ua), (b, ub)| ua.bps.cmp(&ub.bps).then_with(|| b.key.cmp(&a.key)))
    };
    // 잰 값이 없으면 대략 값이라도 쓴다.
    let Some((forwarder, f_uplink)) = pick(true).or_else(|| pick(false)) else {
        return RelayPlan::Direct;
    };
    let mut others: Vec<&Viewer<K>> = viewers.iter().filter(|v| v.key != forwarder.key).collect();
    let forwardable = |v: &Viewer<K>| direct_between(forwarder, v);
    let mut via = Vec::new();
    let mut direct = 0usize;
    if short_of_upload {
        // 포워더와 직접 못 잇는 사람 먼저, 그다음 TURN을 타지 않는 사람 순으로 공유하는 사람이 맡는다.
        others.sort_by_key(|v| (forwardable(v), v.turn_to_sharer, v.key.clone()));
        let mut free = sharer_slots.saturating_sub(1);
        for v in others {
            if !forwardable(v) {
                direct += 1;
                free = free.saturating_sub(1);
            } else if free > 0 && !v.turn_to_sharer {
                direct += 1;
                free -= 1;
            } else {
                via.push(v.key.clone());
            }
        }
    } else {
        for v in others {
            if v.turn_to_sharer && forwardable(v) {
                via.push(v.key.clone());
            } else {
                direct += 1;
            }
        }
    }
    if via.is_empty() {
        return RelayPlan::Direct;
    }
    via.sort();
    let short = sharer_slots < direct + 1 || via.len() > slots(f_uplink.bps);
    RelayPlan::Forward {
        forwarder: forwarder.key.clone(),
        via,
        short,
    }
}

/// 포워더를 바꾸기 전에 새 계획이 이만큼 이어져야 한다 (자꾸 바뀌지 않게).
pub const SWITCH_AFTER: Duration = Duration::from_secs(10);
/// 다른 포워더로 바꾸려면 업로드가 지금 포워더보다 이만큼 커야 한다.
const SWITCH_GAIN: f64 = 1.3;

/// 공유하는 사람이 계획을 들고 있다가, 필요할 때만 바꾼다.
///
/// - 포워더가 나가거나 TURN을 타게 되거나 업로드가 모자라게 되면 바로 바꾼다(교대).
/// - 시청자가 들어오고 나가서 `via`만 바뀌면 포워더는 그대로 두고 바로 바꾼다.
/// - 더 나은 포워더가 생기거나 포워딩이 필요 없어지면 10초 동안 그대로일 때만 바꾼다.
#[derive(Debug, Default)]
pub struct Planner<K> {
    current: Option<RelayPlan<K>>,
    epoch: u64,
    /// 지금과 다른 계획이 처음 나온 시각과 그 계획
    pending: Option<(Instant, RelayPlan<K>)>,
}

impl<K: Clone + Ord + std::hash::Hash> Planner<K> {
    pub fn new() -> Self {
        Self {
            current: None,
            epoch: 0,
            pending: None,
        }
    }

    pub fn current(&self) -> Option<(u64, &RelayPlan<K>)> {
        self.current.as_ref().map(|p| (self.epoch, p))
    }

    /// 공유를 멈추면 계획을 버린다.
    pub fn reset(&mut self) {
        self.current = None;
        self.pending = None;
    }

    /// 새 상태를 넣는다. 계획이 바뀌면 새 번호와 계획을 돌려준다.
    pub fn update(
        &mut self,
        now: Instant,
        sharer_bps: u64,
        need_per_viewer_bps: u64,
        viewers: &[Viewer<K>],
    ) -> Option<(u64, RelayPlan<K>)> {
        let fresh = plan(sharer_bps, need_per_viewer_bps, viewers);
        let Some(current) = self.current.clone() else {
            return Some(self.adopt(fresh));
        };
        if fresh == current {
            self.pending = None;
            return None;
        }
        // 포워더를 맡을 수 있는 사람만 (공유 중이거나 공유하는 사람과 TURN으로만 이어지면 빠진다)
        let uplinks: HashMap<&K, Option<Uplink>> = viewers
            .iter()
            .filter(|v| v.can_forward && !v.turn_to_sharer)
            .map(|v| (&v.key, v.uplink))
            .collect();
        let need = need_per_viewer_bps as f64 * HEADROOM;
        let immediate = match (&current, &fresh) {
            (RelayPlan::Forward { forwarder: cur, .. }, _) => {
                match uplinks.get(cur) {
                    // 포워더가 나감
                    None => true,
                    Some(u) => {
                        let u = u.unwrap_or_default();
                        // 포워더가 한 줄도 못 보내게 됨
                        let broken = (u.bps as f64) < need;
                        // 포워더는 그대로이고 시청자만 바뀜
                        let same_forwarder = fresh.forwarder() == Some(cur);
                        broken || same_forwarder
                    }
                }
            }
            // 포워딩이 없다가 필요해짐 (업로드가 모자라면 기다릴 까닭이 없다)
            (RelayPlan::Direct, RelayPlan::Forward { .. }) => true,
            (RelayPlan::Direct, RelayPlan::Direct) => false,
        };
        if immediate {
            return Some(self.adopt(fresh));
        }
        // 다른 포워더로 바꾸는 것은 업로드가 충분히 클 때만
        if let (
            RelayPlan::Forward { forwarder: cur, .. },
            RelayPlan::Forward { forwarder: new, .. },
        ) = (&current, &fresh)
        {
            let bps = |k: &K| {
                uplinks
                    .get(k)
                    .copied()
                    .flatten()
                    .map(|u| u.bps)
                    .unwrap_or(0) as f64
            };
            if bps(new) < bps(cur) * SWITCH_GAIN {
                self.pending = None;
                return None;
            }
        }
        match &self.pending {
            Some((since, p)) if *p == fresh => {
                if now.saturating_duration_since(*since) >= SWITCH_AFTER {
                    Some(self.adopt(fresh))
                } else {
                    None
                }
            }
            _ => {
                self.pending = Some((now, fresh));
                None
            }
        }
    }

    fn adopt(&mut self, plan: RelayPlan<K>) -> (u64, RelayPlan<K>) {
        self.epoch += 1;
        self.pending = None;
        self.current = Some(plan.clone());
        (self.epoch, plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MBPS: u64 = 1_000_000;

    fn v(key: &str, mbps: u64, basis: UplinkBasis) -> Viewer<String> {
        Viewer {
            key: key.into(),
            uplink: Some(Uplink {
                bps: mbps * MBPS,
                basis,
                relayed: false,
            }),
            can_forward: true,
            turn_to_sharer: false,
            turn_peers: vec![],
        }
    }

    /// 공유하는 사람과 TURN으로만 이어진 시청자
    fn turn(key: &str, mbps: u64) -> Viewer<String> {
        let mut x = v(key, mbps, UplinkBasis::Measured);
        x.uplink.as_mut().unwrap().relayed = true;
        x.turn_to_sharer = true;
        x
    }

    fn fwd(f: &str, via: &[&str], short: bool) -> RelayPlan<String> {
        RelayPlan::Forward {
            forwarder: f.into(),
            via: via.iter().map(|s| s.to_string()).collect(),
            short,
        }
    }

    use UplinkBasis::*;

    #[test]
    fn direct_when_sharer_upload_is_enough() {
        // 3Mbps 화면을 4명에게: 4 × 3.75 = 15Mbps
        let viewers = [
            v("a", 5, Measured),
            v("b", 50, Measured),
            v("c", 5, Measured),
            v("d", 5, Measured),
        ];
        assert_eq!(plan(15 * MBPS, 3 * MBPS, &viewers), RelayPlan::Direct);
    }

    #[test]
    fn forward_through_best_upload() {
        let viewers = [
            v("a", 20, Measured),
            v("b", 50, Set),
            v("c", 10, Measured),
            v("d", 5, Measured),
        ];
        // 8Mbps면 두 줄: 포워더 b와 시청자 한 명(a)에게 직접, 나머지 c, d는 b가
        assert_eq!(
            plan(8 * MBPS, 3 * MBPS, &viewers),
            fwd("b", &["c", "d"], false)
        );
    }

    #[test]
    fn measured_beats_rough_even_if_smaller() {
        let viewers = [v("a", 80, Rough), v("b", 12, Measured), v("c", 5, Measured)];
        assert_eq!(
            plan(4 * MBPS, 3 * MBPS, &viewers),
            fwd("b", &["a", "c"], false)
        );
    }

    #[test]
    fn rough_is_used_when_nothing_else() {
        let viewers = [v("a", 8, Rough), v("b", 20, Rough), v("c", 5, Rough)];
        assert_eq!(
            plan(4 * MBPS, 3 * MBPS, &viewers),
            fwd("b", &["a", "c"], false)
        );
    }

    #[test]
    fn turn_viewers_never_forward_and_go_through_forwarder_first() {
        let viewers = [
            turn("a", 100),
            v("b", 20, Measured),
            v("c", 10, Measured),
            v("d", 10, Measured),
        ];
        // 공유하는 사람 두 줄: 포워더 b + TURN을 타지 않는 c. TURN을 타는 a는 b가 맡는다.
        assert_eq!(
            plan(8 * MBPS, 3 * MBPS, &viewers),
            fwd("b", &["a", "d"], false)
        );
    }

    #[test]
    fn turn_viewer_alone_is_reason_to_forward() {
        // 업로드는 넉넉하지만 a가 TURN으로만 이어져서, a와 직접 이어진 b가 대신 보낸다.
        let viewers = [turn("a", 10), v("b", 20, Measured), v("c", 10, Measured)];
        assert_eq!(plan(20 * MBPS, 3 * MBPS, &viewers), fwd("b", &["a"], false));
        // b와 c 모두 a와도 TURN으로만 이어지면 TURN으로 받는다.
        let mut viewers = viewers;
        viewers[1].turn_peers = vec!["a".into()];
        viewers[2].turn_peers = vec!["a".into()];
        assert_eq!(plan(20 * MBPS, 3 * MBPS, &viewers), RelayPlan::Direct);
    }

    #[test]
    fn viewer_unreachable_from_forwarder_stays_with_sharer() {
        let mut viewers = vec![
            v("a", 20, Measured),
            v("b", 50, Measured),
            v("c", 10, Measured),
        ];
        viewers[1].turn_peers = vec!["c".into()];
        // 공유하는 사람은 한 줄뿐이지만 b가 c와 직접 못 이으므로 c도 맡아야 한다 (모자람).
        assert_eq!(plan(4 * MBPS, 3 * MBPS, &viewers), fwd("b", &["a"], true));
    }

    #[test]
    fn short_when_forwarder_cannot_cover_everyone() {
        let viewers = [
            v("a", 4, Measured),
            v("b", 4, Measured),
            v("c", 4, Measured),
            v("d", 4, Measured),
        ];
        // 공유하는 사람 한 줄(포워더 a만), a도 한 줄밖에 못 보내는데 셋을 맡아야 함
        assert_eq!(
            plan(4 * MBPS, 3 * MBPS, &viewers),
            fwd("a", &["b", "c", "d"], true)
        );
    }

    #[test]
    fn no_candidate_means_direct() {
        let viewers = [
            turn("a", 50),
            Viewer {
                key: "b".to_string(),
                uplink: None,
                can_forward: true,
                turn_to_sharer: false,
                turn_peers: vec![],
            },
        ];
        assert_eq!(plan(3 * MBPS, 3 * MBPS, &viewers), RelayPlan::Direct);
    }

    #[test]
    fn sharing_viewer_never_forwards() {
        let mut viewers = vec![
            v("a", 20, Measured),
            v("b", 50, Measured),
            v("c", 10, Measured),
        ];
        viewers[1].can_forward = false;
        assert_eq!(
            plan(4 * MBPS, 3 * MBPS, &viewers),
            fwd("a", &["b", "c"], false)
        );
    }

    #[test]
    fn one_viewer_is_always_direct() {
        assert_eq!(
            plan(MBPS, 3 * MBPS, &[v("a", 50, Measured)]),
            RelayPlan::Direct
        );
    }

    #[test]
    fn planner_hands_over_when_forwarder_leaves() {
        let t0 = Instant::now();
        let mut p = Planner::new();
        let viewers = vec![
            v("a", 20, Measured),
            v("b", 50, Measured),
            v("c", 10, Measured),
        ];
        let (e1, first) = p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert_eq!(first, fwd("b", &["a", "c"], false));
        // 같은 상태면 그대로
        assert!(p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).is_none());
        // b가 나감 → 기다리지 않고 a로
        let viewers: Vec<_> = viewers.into_iter().filter(|x| x.key != "b").collect();
        let (e2, second) = p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert_eq!(second, fwd("a", &["c"], false));
        assert!(e2 > e1);
    }

    #[test]
    fn planner_hands_over_when_forwarder_goes_through_turn() {
        let t0 = Instant::now();
        let mut p = Planner::new();
        let mut viewers = vec![
            v("a", 20, Measured),
            v("b", 50, Measured),
            v("c", 10, Measured),
        ];
        p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        viewers[1].turn_to_sharer = true;
        let (_, plan) = p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert_eq!(plan, fwd("a", &["b", "c"], false));
    }

    #[test]
    fn planner_keeps_forwarder_when_viewers_change() {
        let t0 = Instant::now();
        let mut p = Planner::new();
        let mut viewers = vec![v("a", 20, Measured), v("b", 50, Measured)];
        // 공유하는 사람이 한 줄(3.75Mbps)만 보낼 수 있으면 둘에게도 포워딩
        p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        viewers.push(v("c", 30, Measured));
        let (_, plan) = p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert_eq!(plan, fwd("b", &["a", "c"], false));
    }

    #[test]
    fn planner_waits_before_switching_to_better_forwarder() {
        let t0 = Instant::now();
        let mut p = Planner::new();
        let mut viewers = vec![
            v("a", 20, Measured),
            v("b", 30, Measured),
            v("c", 10, Measured),
        ];
        let (_, first) = p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert_eq!(first.forwarder(), Some(&"b".to_string()));
        // c가 조금 더 커져도(1.3배 미만) 바꾸지 않음
        viewers[2] = v("c", 35, Measured);
        assert!(p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).is_none());
        assert!(p
            .update(t0 + Duration::from_secs(30), 4 * MBPS, 3 * MBPS, &viewers)
            .is_none());
        // 훨씬 커지면 10초 뒤에 바꿈
        viewers[2] = v("c", 80, Measured);
        assert!(p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).is_none());
        assert!(p
            .update(t0 + Duration::from_secs(5), 4 * MBPS, 3 * MBPS, &viewers)
            .is_none());
        let (_, plan) = p
            .update(t0 + Duration::from_secs(11), 4 * MBPS, 3 * MBPS, &viewers)
            .unwrap();
        assert_eq!(plan.forwarder(), Some(&"c".to_string()));
    }

    #[test]
    fn planner_waits_before_dropping_forwarding() {
        let t0 = Instant::now();
        let mut p = Planner::new();
        let viewers = vec![v("a", 20, Measured), v("b", 50, Measured)];
        p.update(t0, 3 * MBPS, 3 * MBPS, &viewers).unwrap();
        // 업로드가 넉넉해져도 바로 끄지 않음
        assert!(p.update(t0, 20 * MBPS, 3 * MBPS, &viewers).is_none());
        let (_, plan) = p
            .update(t0 + Duration::from_secs(10), 20 * MBPS, 3 * MBPS, &viewers)
            .unwrap();
        assert_eq!(plan, RelayPlan::Direct);
        // 다시 모자라지면 바로 켬
        let (_, plan) = p
            .update(t0 + Duration::from_secs(11), 3 * MBPS, 3 * MBPS, &viewers)
            .unwrap();
        assert_eq!(plan.forwarder(), Some(&"b".to_string()));
    }

    #[test]
    fn meter_prefers_measured_and_decays() {
        let t0 = Instant::now();
        let mut m = UplinkMeter::new(None);
        assert!(m.current(t0).is_none());
        // 소리만: 대략 값
        m.update(
            t0,
            &[LinkSample {
                available_bps: 300_000.0,
                sent_bps: 40_000.0,
                relayed: false,
                video_limited: false,
            }],
        );
        assert_eq!(m.current(t0).unwrap().basis, Rough);
        // 영상을 보내는 동안: 두 연결 합
        let links = [
            LinkSample {
                available_bps: 6_000_000.0,
                sent_bps: 2_500_000.0,
                relayed: false,
                video_limited: false,
            },
            LinkSample {
                available_bps: 4_000_000.0,
                sent_bps: 2_500_000.0,
                relayed: true,
                video_limited: false,
            },
        ];
        m.update(t0, &links);
        let u = m.current(t0).unwrap();
        assert_eq!((u.bps, u.basis, u.relayed), (10_000_000, Measured, true));
        // 공유를 멈추고 대략 값이 들어와도 잰 값을 남기고, 30초에 반으로 줄인다
        let t1 = t0 + Duration::from_secs(30);
        m.update(
            t1,
            &[LinkSample {
                available_bps: 500_000.0,
                sent_bps: 40_000.0,
                relayed: false,
                video_limited: false,
            }],
        );
        let u = m.current(t1).unwrap();
        assert_eq!(u.basis, Measured);
        assert!((4_900_000..=5_100_000).contains(&u.bps), "{u:?}");
        assert!(!u.relayed);
        // 2분이 넘으면 대략 값으로 본다
        assert_eq!(
            m.current(t0 + Duration::from_secs(150)).unwrap().basis,
            Rough
        );
    }

    #[test]
    fn probe_turns_rough_into_measured() {
        let t0 = Instant::now();
        let mut m = UplinkMeter::new(None);
        m.update(
            t0,
            &[LinkSample {
                available_bps: 5_000_000.0,
                sent_bps: 40_000.0,
                relayed: false,
                video_limited: false,
            }],
        );
        assert_eq!(m.current(t0).unwrap().basis, Rough);
        // 잰 값이 대략 값보다 작아도 믿는다
        m.probed(t0, 3_000_000.0);
        let u = m.current(t0).unwrap();
        assert_eq!((u.bps, u.basis), (3_000_000, Measured));
        // 더 작은 값은 무시, 더 큰 값은 받는다
        m.probed(t0, 1_000_000.0);
        assert_eq!(m.current(t0).unwrap().bps, 3_000_000);
        m.probed(t0, 30_000_000.0);
        assert_eq!(m.current(t0).unwrap().bps, 30_000_000);
    }

    #[test]
    fn meter_uses_fixed_value() {
        let mut m = UplinkMeter::new(Some(7 * MBPS));
        let u = m.current(Instant::now()).unwrap();
        assert_eq!((u.bps, u.basis), (7 * MBPS, Set));
        m.update(
            Instant::now(),
            &[LinkSample {
                available_bps: 1.0,
                sent_bps: 0.0,
                relayed: true,
                video_limited: false,
            }],
        );
        assert!(m.current(Instant::now()).unwrap().relayed);
    }

    #[test]
    fn announce_only_on_real_change() {
        let a = Uplink {
            bps: 10 * MBPS,
            basis: Measured,
            relayed: false,
        };
        assert!(worth_announcing(None, &a));
        assert!(!worth_announcing(
            Some(&a),
            &Uplink {
                bps: 11 * MBPS,
                ..a
            }
        ));
        assert!(worth_announcing(
            Some(&a),
            &Uplink {
                bps: 13 * MBPS,
                ..a
            }
        ));
        assert!(worth_announcing(Some(&a), &Uplink { basis: Rough, ..a }));
        assert!(worth_announcing(Some(&a), &Uplink { relayed: true, ..a }));
    }

    #[test]
    fn uplink_line_is_readable() {
        let u = |basis, relayed| Uplink {
            bps: 12_340_000,
            basis,
            relayed,
        };
        assert_eq!(u(Rough, false).line(), "12.3Mbps (대략)");
        assert_eq!(u(Measured, true).line(), "12.3Mbps (잰 값), TURN 중계");
        assert_eq!(u(Set, false).line(), "12.3Mbps (직접 정함)");
    }

    #[test]
    fn two_viewers_are_enough_to_forward() {
        let viewers = [v("a", 20, Measured), v("b", 50, Measured)];
        assert_eq!(
            plan(4 * MBPS, 3 * MBPS, &viewers),
            fwd("b", &["a"], false),
            "두 줄은 못 보낸다"
        );
    }

    #[test]
    fn helper_for_a_turn_viewer_must_reach_them_directly() {
        // 업로드는 넉넉하고, 큰 b는 TURN 시청자 t와 직접 이어지지 않았다
        let mut b = v("b", 50, Measured);
        b.turn_peers = vec!["t".into()];
        let viewers = [v("a", 20, Measured), b, turn("t", 10)];
        assert_eq!(
            plan(100 * MBPS, 3 * MBPS, &viewers),
            fwd("a", &["t"], false)
        );
    }

    #[test]
    fn short_when_the_sharer_cannot_cover_unreachable_viewers() {
        // 공유하는 사람은 한 줄(3.75Mbps)만 보낼 수 있는데 포워더와 x에게 한 줄씩 보내야 한다
        let mut x = v("x", 1, Measured);
        x.turn_peers = vec!["f".into()];
        let viewers = [v("f", 50, Measured), x, v("y", 1, Measured)];
        assert_eq!(plan(4 * MBPS, 3 * MBPS, &viewers), fwd("f", &["y"], true));
        assert_eq!(plan(8 * MBPS, 3 * MBPS, &viewers), fwd("f", &["y"], false));
    }

    #[test]
    fn forwarder_that_fits_exactly_is_not_short() {
        // 두 줄에 꼭 맞는 7.5Mbps
        let mut f = v("f", 0, Measured);
        f.uplink.as_mut().unwrap().bps = 7_500_000;
        let viewers = [f.clone(), v("a", 1, Measured), v("b", 1, Measured)];
        assert_eq!(
            plan(4 * MBPS, 3 * MBPS, &viewers),
            fwd("f", &["a", "b"], false)
        );
        f.uplink.as_mut().unwrap().bps = 7_499_999;
        let viewers = [f, v("a", 1, Measured), v("b", 1, Measured)];
        assert_eq!(
            plan(4 * MBPS, 3 * MBPS, &viewers),
            fwd("f", &["a", "b"], true)
        );
    }

    #[test]
    fn waiting_starts_over_when_the_better_plan_changes() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut p = Planner::new();
        let update = |p: &mut Planner<String>, now, b, c| {
            let viewers = [
                v("a", 20, Measured),
                v("b", b, Measured),
                v("c", c, Measured),
            ];
            p.update(now, 4 * MBPS, 3 * MBPS, &viewers)
                .map(|(_, plan)| plan.forwarder().cloned().unwrap())
        };
        assert_eq!(update(&mut p, t0, 1, 1).as_deref(), Some("a"));
        assert_eq!(update(&mut p, at(1), 90, 1), None);
        assert_eq!(update(&mut p, at(8), 1, 90), None);
        assert_eq!(update(&mut p, at(12), 1, 90), None, "c는 4초째다");
        assert_eq!(update(&mut p, at(18), 1, 90).as_deref(), Some("c"));
    }

    #[test]
    fn forwarder_with_exactly_one_line_is_not_replaced_in_a_hurry() {
        let t0 = Instant::now();
        let mut p = Planner::new();
        let mut viewers = [v("a", 0, Measured), v("b", 10, Measured)];
        p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        viewers[1].uplink.as_mut().unwrap().bps = 3_750_000;
        viewers[0].uplink.as_mut().unwrap().bps = 50 * MBPS;
        assert!(p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).is_none());
    }

    #[test]
    fn better_grounded_or_larger_value_is_kept() {
        let t0 = Instant::now();
        let rough = |bps| (bps, 0.0);
        let measured = |bps| (bps, MEASURED_MIN_SEND_BPS);
        for (first, second, kept) in [
            (rough(3e6), rough(2e6), (3_000_000, Rough)),
            (rough(2e6), rough(3e6), (3_000_000, Rough)),
            (rough(3e6), measured(2e6), (2_000_000, Measured)),
            (measured(2e6), rough(3e6), (2_000_000, Measured)),
            (measured(3e6), measured(2e6), (3_000_000, Measured)),
            (measured(2e6), measured(3e6), (3_000_000, Measured)),
        ] {
            let mut m = UplinkMeter::new(None);
            for (available_bps, sent_bps) in [first, second] {
                m.update(
                    t0,
                    &[LinkSample {
                        available_bps,
                        sent_bps,
                        ..LinkSample::default()
                    }],
                );
            }
            let u = m.current(t0).unwrap();
            assert_eq!((u.bps, u.basis), kept, "{first:?} {second:?}");
        }
    }

    #[test]
    fn meter_adds_links_and_uses_what_was_really_sent() {
        let t0 = Instant::now();
        let link = |available_bps, sent_bps| LinkSample {
            available_bps,
            sent_bps,
            ..LinkSample::default()
        };
        let read = |links: &[LinkSample]| {
            let mut m = UplinkMeter::new(None);
            m.update(t0, links);
            m.current(t0).map(|u| (u.bps, u.basis))
        };
        // 혼잡 제어가 아직 모르는(0) 연결은 보낸 양을 센다
        assert_eq!(
            read(&[link(300_000.0, 100_000.0), link(0.0, 50_000.0)]),
            Some((350_000, Rough))
        );
        // 두 연결이 보낸 양을 더해 문턱(200kbps)을 본다
        assert_eq!(
            read(&[link(3e6, 120_000.0), link(2e6, 80_000.0)]),
            Some((5_000_000, Measured))
        );
        assert_eq!(
            read(&[link(3e6, 120_000.0), link(2e6, 79_000.0)]),
            Some((5_000_000, Rough))
        );
        assert_eq!(read(&[link(0.0, 0.0)]), None);
        assert_eq!(read(&[]), None);
    }

    #[test]
    fn measured_value_is_only_rough_after_two_minutes() {
        let t0 = Instant::now();
        let mut m = UplinkMeter::new(None);
        m.probed(t0, 0.0);
        assert!(m.current(t0).is_none(), "0으로 잰 것은 버린다");
        m.probed(t0, 16e6);
        let at = |s| m.current(t0 + Duration::from_secs(s)).unwrap();
        assert_eq!((at(30).bps, at(30).basis), (8 * MBPS, Measured));
        assert_eq!((at(120).bps, at(120).basis), (MBPS, Measured));
        assert_eq!(at(121).basis, Rough);
    }

    #[test]
    fn no_links_forget_turn_but_keep_the_peak() {
        let t0 = Instant::now();
        let mut m = UplinkMeter::new(None);
        let link = LinkSample {
            available_bps: 5e6,
            sent_bps: 1e6,
            relayed: true,
            video_limited: false,
        };
        m.update(t0, &[link]);
        assert!(m.current(t0).unwrap().relayed);
        m.update(t0, &[]);
        let u = m.current(t0).unwrap();
        assert_eq!((u.bps, u.relayed), (5 * MBPS, false));
    }

    #[test]
    fn twenty_percent_is_the_limit_for_announcing() {
        let up = |bps| Uplink {
            bps,
            basis: Rough,
            relayed: false,
        };
        assert!(!worth_announcing(Some(&up(1000)), &up(1200)));
        assert!(worth_announcing(Some(&up(1000)), &up(1201)));
        assert!(!worth_announcing(Some(&up(1000)), &up(800)));
        assert!(worth_announcing(Some(&up(1000)), &up(799)));
        assert!(!worth_announcing(Some(&up(0)), &up(0)));
        assert!(worth_announcing(Some(&up(0)), &up(1)));
    }

    #[test]
    fn upload_that_fits_exactly_is_enough() {
        // 한 명에게 3Mbps × 1.25 = 3.75Mbps. 두 명이면 7.5Mbps
        let viewers = [v("a", 20, Measured), v("b", 30, Measured)];
        assert_eq!(plan(7_500_000, 3 * MBPS, &viewers), RelayPlan::Direct);
        assert_eq!(plan(7_499_999, 3 * MBPS, &viewers), fwd("b", &["a"], false));
        assert_eq!(plan::<String>(0, 3 * MBPS, &[]), RelayPlan::Direct);
        assert_eq!(RelayPlan::<String>::Direct.forwarder(), None);
    }

    #[test]
    fn same_upload_picks_the_same_person_everywhere() {
        // 업로드가 같으면 키가 앞선 사람: 참가자마다 다르게 정하면 안 된다
        let mut viewers = vec![
            v("b", 20, Measured),
            v("a", 20, Measured),
            v("c", 20, Measured),
        ];
        assert_eq!(
            plan(4 * MBPS, 3 * MBPS, &viewers),
            fwd("a", &["b", "c"], false)
        );
        viewers.reverse();
        assert_eq!(
            plan(4 * MBPS, 3 * MBPS, &viewers),
            fwd("a", &["b", "c"], false)
        );
    }

    #[test]
    fn sharer_keeps_as_many_viewers_as_fit() {
        let viewers = [
            v("a", 1, Measured),
            v("b", 1, Measured),
            v("c", 1, Measured),
            v("z", 50, Measured),
        ];
        // 두 줄이 들어가면 포워더 말고 한 명 더, 세 줄이면 두 명 더 직접
        assert_eq!(
            plan(8 * MBPS, 3 * MBPS, &viewers),
            fwd("z", &["b", "c"], false)
        );
        assert_eq!(plan(12 * MBPS, 3 * MBPS, &viewers), fwd("z", &["c"], false));
        // 포워더에게 보낼 한 줄도 모자라면 모자란 것으로 알린다
        assert_eq!(
            plan(3 * MBPS, 3 * MBPS, &viewers),
            fwd("z", &["a", "b", "c"], true)
        );
    }

    #[test]
    fn unreachable_viewer_uses_up_the_sharers_room() {
        // 두 줄이 들어가는 공유자: 하나는 포워더 z, 하나는 z와 직접 못 잇는 c
        let mut c = v("c", 1, Measured);
        c.turn_peers = vec!["z".into()];
        let viewers = [v("a", 1, Measured), c, v("z", 50, Measured)];
        assert_eq!(plan(8 * MBPS, 3 * MBPS, &viewers), fwd("z", &["a"], false));
    }

    #[test]
    fn planner_can_be_read_and_reset() {
        let t0 = Instant::now();
        let mut p = Planner::new();
        assert!(p.current().is_none());
        let viewers = [v("a", 10, Measured), v("b", 30, Measured)];
        let (epoch, first) = p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert_eq!(p.current(), Some((epoch, &first)));
        p.reset();
        assert!(p.current().is_none());
        // 다시 공유하면 번호가 이어진다 (옛 계획과 헷갈리지 않게)
        let (again, _) = p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert!(again > epoch);
    }

    #[test]
    fn planner_starts_forwarding_at_once_when_upload_drops() {
        let t0 = Instant::now();
        let mut p = Planner::new();
        let viewers = [v("a", 10, Measured), v("b", 30, Measured)];
        let (_, first) = p.update(t0, 20 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert_eq!(first, RelayPlan::Direct);
        let (_, next) = p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert_eq!(next, fwd("b", &["a"], false));
    }

    #[test]
    fn planner_replaces_a_forwarder_that_cannot_send_one_line() {
        let t0 = Instant::now();
        let mut p = Planner::new();
        let mut viewers = [v("a", 10, Measured), v("b", 30, Measured)];
        p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        // 한 줄에 드는 3.75Mbps보다 적어지면 10초를 기다리지 않는다
        viewers[1].uplink.as_mut().unwrap().bps = 3_749_999;
        let (_, next) = p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert_eq!(next, fwd("a", &["b"], false));
        // 업로드를 아예 알리지 않게 된 때도 마찬가지
        viewers[0].uplink = None;
        viewers[1].uplink.as_mut().unwrap().bps = 30 * MBPS;
        let (_, next) = p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
        assert_eq!(next, fwd("b", &["a"], false));
    }

    #[test]
    fn planner_needs_thirty_percent_more_to_switch() {
        let t0 = Instant::now();
        let later = t0 + SWITCH_AFTER;
        let forwarder_after = |b_mbps: u64| {
            let mut p = Planner::new();
            let mut viewers = [v("a", 10, Measured), v("b", 5, Measured)];
            p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).unwrap();
            viewers[1] = v("b", b_mbps, Measured);
            assert!(p.update(t0, 4 * MBPS, 3 * MBPS, &viewers).is_none());
            p.update(later, 4 * MBPS, 3 * MBPS, &viewers);
            p.current().unwrap().1.forwarder().unwrap().clone()
        };
        assert_eq!(forwarder_after(12), "a");
        assert_eq!(forwarder_after(13), "b");
    }
}
