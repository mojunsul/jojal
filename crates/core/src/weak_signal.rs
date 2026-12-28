//! 신호가 약할 때 화면 공유 해상도를 한 단계씩 낮춰 fps를 지킨다 (#167).
//!
//! 친구 한 명에게 보내는 연결마다 하나씩 둔다. 2초쯤마다 그 연결의 숫자를 넣으면
//! 해상도를 바꿀 때만 알려 준다. 자주 오르내리지 않게 기다리는 시간을 둔다.

use std::time::{Duration, Instant};

use crate::quality::CallStats;

/// 원래 해상도 아래로 내려가는 단계 (세로 픽셀). 원래보다 크거나 같은 단계는 건너뛴다.
pub const STEPS: [u32; 2] = [720, 540];
/// 대역폭 때문에 fps가 이만큼(고른 fps에 대한 비율) 아래면 모자란 것이다.
const LOW_FPS_SHARE: f64 = 0.8;
/// 업로드 여유가 그 크기의 비트레이트 상한(원래 크기 상한 × 화소 비율)의 이 배 이상이면 감당한다.
const HEADROOM_MARGIN: f64 = 1.0;
/// 모자란 것이 이 시간 이어지면 내린다.
const DOWN_AFTER: Duration = Duration::from_secs(2);
/// 더 큰 크기를 감당하는 것이 이 시간 이어지면 올린다. 오르내리면 늘어난다.
const UP_AFTER: Duration = Duration::from_secs(3);
const MAX_UP_AFTER: Duration = Duration::from_secs(24);
/// 올렸다가 이 시간 안에 다시 내리면 오르내림으로 본다.
const FLAP_WINDOW: Duration = Duration::from_secs(10);
/// 올린 뒤 이 시간을 버티면 올리기 확인 시간을 처음으로 되돌린다.
const CALM_AFTER: Duration = Duration::from_secs(20);
/// 여유가 있는데도 "대역폭 때문"이라며 프레임이 이 시간 넘게 묶여 있으면 제한을 새로 시작한다.
const STUCK_FOR: Duration = Duration::from_secs(4);
const UNSTICK_EVERY: Duration = Duration::from_secs(15);
/// 안내 글은 올라간 크기가 이 시간 이어진 뒤에 바꾼다 (내려갈 때는 바로).
const NOTICE_UP_AFTER: Duration = Duration::from_secs(4);
/// 찍히는 장 수가 이보다 적으면 화면이 거의 안 바뀌는 것이라 모자람을 따지지 않는다.
const STILL_FPS: f64 = 5.0;
/// 내리기는 최근 이만큼의 업로드 여유 중 가운데값으로 본다: 멈춤 뒤 잠깐 튀는 값도, 멈춘 순간
/// 잠깐 꺼지는 값도 한 번으로는 판단을 바꾸지 않는다.
const RECENT: usize = 3;

/// 한 번 잰 연결 숫자 중 판단에 쓰는 것.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// libwebrtc가 대역폭 때문에 화질을 낮추고 있는지
    pub bandwidth_limited: bool,
    /// libwebrtc가 CPU 때문에 화질을 낮추고 있는지 (그때는 망 탓이 아니다)
    pub cpu_limited: bool,
    /// 지난번 뒤로 화면에서 새로 찍힌 장 수 (1초당). 모르면 `None`.
    pub captured_fps: Option<f64>,
    /// 실제로 보낸 fps
    pub fps: f64,
    /// 실제로 보낸 비트레이트 (bps, 모르면 0)
    pub bitrate_bps: f64,
    /// 혼잡 제어가 잰 업로드 여유 (bps)
    pub headroom_bps: Option<f64>,
    /// 원래 크기로 보낼 때의 비트레이트 상한 (bps)
    pub cap_bps: f64,
}

impl Sample {
    /// 화면을 보내고 있지 않으면 `None`.
    pub fn from_stats(stats: &CallStats, cap_bps: f64) -> Option<Self> {
        let v = stats.video_send.as_ref()?;
        Some(Self {
            bandwidth_limited: v.limited_by == "대역폭",
            cpu_limited: v.limited_by == "CPU",
            captured_fps: None,
            fps: v.fps,
            bitrate_bps: if v.bitrate_known { v.bitrate_bps } else { 0.0 },
            headroom_bps: stats.available_outgoing_bps,
            cap_bps,
        })
    }
}

/// 한 연결의 해상도 단계.
#[derive(Debug, Clone)]
pub struct Ladder {
    source: u32,
    target_fps: f64,
    /// 지금 쓰는 단계 (0이면 원래 해상도)
    level: usize,
    low_since: Option<Instant>,
    /// 더 큰 단계를 감당하기 시작한 때
    up_since: Option<Instant>,
    changed_at: Option<Instant>,
    raised_at: Option<Instant>,
    /// 올리기 전에 감당하는 것이 이어져야 하는 시간
    up_after: Duration,
    stuck_since: Option<Instant>,
    unstuck_at: Option<Instant>,
    unstick: bool,
    /// 화면에 알린 크기 (`None`이면 원래 크기)
    noticed: Option<u32>,
    /// 최근 업로드 여유 (bps)
    recent: std::collections::VecDeque<f64>,
}

impl Ladder {
    /// `source`는 이 연결로 보낼 수 있는 가장 큰 세로 픽셀.
    pub fn new(source: u32, target_fps: f64) -> Self {
        Self {
            source,
            target_fps,
            level: 0,
            low_since: None,
            up_since: None,
            changed_at: None,
            raised_at: None,
            up_after: UP_AFTER,
            stuck_since: None,
            unstuck_at: None,
            unstick: false,
            noticed: None,
            recent: std::collections::VecDeque::with_capacity(RECENT),
        }
    }

    /// 단계마다 세로 픽셀. 맨 앞이 원래 해상도.
    fn heights(&self) -> Vec<u32> {
        std::iter::once(self.source)
            .chain(STEPS.into_iter().filter(|h| *h < self.source))
            .collect()
    }

    pub fn source(&self) -> u32 {
        self.source
    }

    /// 낮춘 세로 픽셀. 원래 해상도면 `None`.
    pub fn lowered(&self) -> Option<u32> {
        (self.level > 0).then(|| self.heights()[self.level])
    }

    /// libwebrtc의 프레임 제한을 새로 시작할 때가 됐는지 (한 번 읽으면 지운다).
    pub fn take_unstick(&mut self) -> bool {
        std::mem::take(&mut self.unstick)
    }

    /// 화면에 알려 둔 크기 (`None`이면 원래 크기).
    pub fn noticed(&self) -> Option<u32> {
        self.noticed
    }

    /// 화면에 알릴 크기가 바뀌었으면 새 값 (`Some(None)`이면 원래 크기로 돌아옴).
    ///
    /// 내려갈 때는 바로 알리고, 올라간 것은 그 크기가 [`NOTICE_UP_AFTER`] 이어진 뒤에 알린다.
    pub fn notice(&mut self, now: Instant) -> Option<Option<u32>> {
        let target = self.lowered();
        if target == self.noticed {
            return None;
        }
        let size = |h: Option<u32>| h.unwrap_or(u32::MAX);
        let lower = size(target) < size(self.noticed);
        let settled = self.changed_at.is_none_or(|t| now - t >= NOTICE_UP_AFTER);
        if lower || settled {
            self.noticed = target;
            return Some(target);
        }
        None
    }

    /// 숫자를 하나 넣는다. 해상도를 바꿔야 하면 참.
    pub fn sample(&mut self, now: Instant, s: Sample) -> bool {
        let heights = self.heights();
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(s.headroom_bps.unwrap_or(0.0));
        let room_now = s.headroom_bps.unwrap_or(0.0);
        let room_low = {
            let mut r: Vec<f64> = self.recent.iter().copied().collect();
            r.sort_by(f64::total_cmp);
            r[(r.len() - 1) / 2]
        };
        // 이 크기의 비트레이트 상한(원래 크기 상한 × 화소 비율)만큼 보낼 여유가 있는지
        let need = |h: u32| s.cap_bps * (h as f64 / self.source as f64).powi(2) * HEADROOM_MARGIN;
        // 여유로 감당할 수 있는 가장 큰 단계 (아무것도 못 하면 가장 작은 단계)
        let best_for = |room: f64| {
            heights
                .iter()
                .position(|h| room >= need(*h))
                .unwrap_or(heights.len() - 1)
        };
        let (best_up, best_down) = (best_for(room_now), best_for(room_low));
        // 찍힌 만큼보다 프레임이 모자라고 CPU 탓이 아니다. "대역폭 때문" 표시는 보지 않는다:
        // 멈춤 뒤에는 잠깐 지워지기도 한다. 화면이 거의 안 바뀌면 따지지 않는다.
        let expected = s
            .captured_fps
            .map_or(self.target_fps, |c| c.min(self.target_fps));
        let short = expected >= STILL_FPS && s.fps < expected * LOW_FPS_SHARE && !s.cpu_limited;
        // 최근 여유가 지금 크기를 감당 못 하는데 프레임도 모자라면 내린다.
        let low = short && best_down > self.level;
        // 여유가 지금 크기를 줄곧 감당하는데 프레임이 묶여 있으면 libwebrtc 쪽이 묶인 것이다.
        // 여유가 모자라 fps가 낮은 것은 묶인 것이 아니다: 그때 새로 시작하면 오히려 더 낮게 묶인다.
        let stuck = short && room_low >= need(heights[self.level]);
        // 올리기는 libwebrtc의 "대역폭 때문" 표시를 보지 않는다 (망이 풀려도 남아 있는 일이 있다).
        let up = best_up < self.level;
        let since = |slot: Option<Instant>, on: bool| if on { slot.or(Some(now)) } else { None };
        self.low_since = since(self.low_since, low);
        self.up_since = since(self.up_since, up);
        self.stuck_since = since(self.stuck_since, stuck);

        let lasted = |t: Option<Instant>, d: Duration| t.is_some_and(|t| now - t >= d);
        if lasted(self.stuck_since, STUCK_FOR)
            && self.unstuck_at.is_none_or(|t| now - t >= UNSTICK_EVERY)
        {
            self.unstick = true;
            self.unstuck_at = Some(now);
        }
        // 바꾼 뒤에는 처음부터 다시 센다 ([`Self::changed`]): 바꾼 직후 곧바로 다시 바뀌지 않는다.
        if lasted(self.low_since, DOWN_AFTER) {
            // 올리자마자 다시 약해지면 다음 올리기는 더 오래 확인한다.
            match self.raised_at.map(|t| now - t) {
                Some(d) if d < FLAP_WINDOW => self.up_after = (self.up_after * 2).min(MAX_UP_AFTER),
                Some(d) if d < CALM_AFTER => {}
                _ => self.up_after = UP_AFTER,
            }
            self.level = best_down;
            self.changed(now);
            return true;
        }
        if lasted(self.up_since, self.up_after) {
            self.level = best_up;
            self.raised_at = Some(now);
            self.changed(now);
            return true;
        }
        false
    }

    fn changed(&mut self, now: Instant) {
        self.changed_at = Some(now);
        self.low_since = None;
        self.up_since = None;
        self.stuck_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::VideoSendStats;

    const SEC: Duration = Duration::from_secs(1);
    /// 원래 크기(1080p) 상한 6Mbps. 720p는 2.67Mbps, 540p는 1.5Mbps가 필요하다.
    const CAP: f64 = 6e6;

    /// 업로드 여유가 `mbps`인 망. `fps`는 그때 실제로 나간 fps.
    fn net(mbps: f64, fps: f64) -> Sample {
        Sample {
            bandwidth_limited: fps < 50.0,
            cpu_limited: false,
            captured_fps: None,
            fps,
            bitrate_bps: 1e6,
            headroom_bps: Some(mbps * 1e6),
            cap_bps: CAP,
        }
    }

    /// 1초마다 `pick(t)`를 넣고, 해상도가 바뀐 시각(시작에서 몇 초)과 새 크기를 돌려준다.
    fn run(
        l: &mut Ladder,
        t0: Instant,
        span: std::ops::Range<u64>,
        pick: impl Fn(u64) -> Sample,
    ) -> Vec<(u64, Option<u32>)> {
        let mut changes = Vec::new();
        for t in span {
            if l.sample(t0 + SEC * t as u32, pick(t)) {
                changes.push((t, l.lowered()));
            }
        }
        changes
    }

    #[test]
    fn a_sudden_weak_link_goes_straight_to_the_size_it_can_carry() {
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 60.0);
        // 여유 2Mbps: 720p(2.67)도 못 감당하니 540p로 한 번에
        assert_eq!(run(&mut l, t0, 0..10, |_| net(2.0, 12.0)), [(2, Some(540))]);
        // 여유 2Mbps에서 540p는 감당하므로 더 내려갈 곳은 없다
        assert_eq!(run(&mut l, t0, 10..30, |_| net(2.0, 30.0)), []);
    }

    #[test]
    fn a_link_that_can_carry_720_stops_there() {
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 60.0);
        assert_eq!(run(&mut l, t0, 0..10, |_| net(3.0, 20.0)), [(2, Some(720))]);
    }

    #[test]
    fn steps_at_or_above_the_source_are_skipped() {
        let t0 = Instant::now();
        let mut l = Ladder::new(720, 60.0);
        // 720p 원래 상한은 CAP 그대로라 여유 2Mbps면 모자라다
        assert_eq!(run(&mut l, t0, 0..10, |_| net(2.0, 20.0)), [(2, Some(540))]);
        let mut small = Ladder::new(480, 60.0);
        assert_eq!(run(&mut small, t0, 0..10, |_| net(0.5, 10.0)), []);
    }

    #[test]
    fn only_a_short_link_steps_down() {
        let t0 = Instant::now();
        // CPU 때문이면 망 탓이 아니다
        let cpu = Sample {
            bandwidth_limited: false,
            cpu_limited: true,
            ..net(2.0, 10.0)
        };
        // fps가 괜찮으면 그대로
        let fine = net(2.0, 55.0);
        // 여유가 지금 크기를 감당하면 망 탓이 아니다 (묶임은 따로 푼다)
        let roomy = net(8.0, 10.0);
        for s in [cpu, fine, roomy] {
            let mut l = Ladder::new(1080, 60.0);
            assert_eq!(run(&mut l, t0, 0..20, |_| s), [], "{s:?}");
        }
        // 고른 fps가 30이면 24 아래가 낮은 것
        let mut l = Ladder::new(1080, 30.0);
        assert_eq!(run(&mut l, t0, 0..10, |_| net(2.0, 25.0)), []);
        assert_eq!(
            run(&mut l, t0, 10..20, |_| net(2.0, 20.0)),
            [(12, Some(540))]
        );
    }

    #[test]
    fn a_short_link_steps_down_even_without_libwebrtc_saying_so() {
        // 멈춤 뒤에는 libwebrtc가 "대역폭 때문" 표시를 잠깐 지우기도 한다. 여유가 모자라고 fps가
        // 낮으면 망이 모자란 것이다.
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 30.0);
        let quiet = Sample {
            bandwidth_limited: false,
            ..net(2.0, 12.0)
        };
        assert_eq!(run(&mut l, t0, 0..10, |_| quiet), [(2, Some(540))]);
    }

    #[test]
    fn a_bouncing_estimate_does_not_hold_back_the_step_down() {
        // 멈춤이 지나간 순간 혼잡 제어의 여유가 잠깐 크게 튄다 (시험 망: 1.9 → 5.5 → 2.2Mbps,
        // 1080p30 상한 3Mbps를 넘음).
        // 최근 3초의 가운데값으로 보므로 한 번 튀어도 내리기를 미루지 않는다.
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 30.0);
        let changes = run(&mut l, t0, 0..10, |t| {
            if t == 1 {
                net(6.5, 14.0)
            } else {
                net(2.0, 12.0)
            }
        });
        assert_eq!(changes, [(2, Some(540))]);
    }

    #[test]
    fn a_still_screen_is_not_a_short_link() {
        // 화면이 거의 안 바뀌면 찍히는 장 수부터 적다 (맥은 바뀔 때만 준다). 망 탓이 아니다.
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 30.0);
        let still = Sample {
            captured_fps: Some(4.0),
            bandwidth_limited: false,
            ..net(1.0, 1.0)
        };
        assert_eq!(run(&mut l, t0, 0..20, |_| still), []);
        assert!(!l.take_unstick());
        // 찍힌 만큼(12fps)은 거의 다 보내면 모자란 것이 아니다
        let slow_content = Sample {
            captured_fps: Some(12.0),
            ..net(1.0, 11.0)
        };
        assert_eq!(run(&mut l, t0, 20..40, |_| slow_content), []);
        // 찍힌 30장 중 10장만 나가면 모자란 것이다
        let short = Sample {
            captured_fps: Some(30.0),
            ..net(1.0, 10.0)
        };
        assert_eq!(run(&mut l, t0, 40..50, |_| short), [(42, Some(540))]);
    }

    #[test]
    fn a_stuck_limit_without_the_flag_is_restarted_too() {
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 30.0);
        let quiet_stuck = Sample {
            bandwidth_limited: false,
            ..net(8.0, 12.0)
        };
        let mut at = Vec::new();
        for t in 0..10 {
            l.sample(t0 + SEC * t, quiet_stuck);
            if l.take_unstick() {
                at.push(t);
            }
        }
        assert_eq!(at, [4]);
    }

    #[test]
    fn a_short_link_at_the_smallest_size_is_not_restarted_over_and_over() {
        // 가장 작은 크기에서 여유가 정말 모자라 1~2fps면 새로 시작해도 나아지지 않는다.
        // 시험 망(2Mbit + 0.6~1초 멈춤)에서 5초마다 새로 시작하면 네 번 중 두 번 540p 1fps에
        // 묶이고 망이 풀린 뒤에도 30초 넘게 그대로였다. 새로 시작하지 않으면 네 번 중 세 번 30fps.
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 30.0);
        run(&mut l, t0, 0..5, |_| net(0.5, 15.0));
        assert_eq!(l.lowered(), Some(540));
        l.take_unstick();
        let mut at = Vec::new();
        for t in 5..60 {
            l.sample(t0 + SEC * t, net(0.5, 1.0));
            if l.take_unstick() {
                at.push(t);
            }
        }
        assert_eq!(at, Vec::<u32>::new());
    }

    #[test]
    fn one_good_second_restarts_the_count() {
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 60.0);
        let changes = run(&mut l, t0, 0..10, |t| {
            if t == 1 {
                net(2.0, 55.0)
            } else {
                net(2.0, 12.0)
            }
        });
        assert_eq!(changes, [(4, Some(540))]);
    }

    #[test]
    fn a_sudden_good_link_goes_straight_back_to_full_size() {
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 60.0);
        run(&mut l, t0, 0..10, |_| net(2.0, 12.0));
        assert_eq!(l.lowered(), Some(540));
        // 여유 20Mbps가 3초 이어지면 1080p로 한 번에
        assert_eq!(run(&mut l, t0, 10..30, |_| net(20.0, 30.0)), [(13, None)]);
    }

    #[test]
    fn it_climbs_only_as_far_as_the_link_carries() {
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 60.0);
        run(&mut l, t0, 0..10, |_| net(1.0, 8.0));
        assert_eq!(l.lowered(), Some(540));
        // 3Mbps: 720p까지만
        assert_eq!(
            run(&mut l, t0, 10..30, |_| net(3.0, 30.0)),
            [(13, Some(720))]
        );
        // 5.5Mbps: 1080p(6)에는 모자라 그대로
        assert_eq!(run(&mut l, t0, 30..50, |_| net(5.5, 30.0)), []);
    }

    #[test]
    fn it_does_not_change_again_right_after_a_change() {
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 60.0);
        // 2초에 내린 뒤 바로 좋아져도 감당이 3초 이어져야 한다 (3초부터 세어 6초)
        let changes = run(&mut l, t0, 0..20, |t| {
            if t < 3 {
                net(2.0, 12.0)
            } else {
                net(20.0, 30.0)
            }
        });
        assert_eq!(changes, [(2, Some(540)), (6, None)]);
        // 올린 바로 뒤 약해지면: 최근 3초 여유의 가운데값이 모자라게 되는 8초부터 2초를 센다
        let changes = run(&mut l, t0, 7..20, |_| net(2.0, 12.0));
        assert_eq!(changes, [(10, Some(540))]);
    }

    #[test]
    fn going_up_and_straight_back_down_makes_the_next_rise_wait_longer() {
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 60.0);
        let mut t = 0;
        let mut waits = Vec::new();
        for _ in 0..6 {
            let down = run(&mut l, t0, t..t + 10, |_| net(2.0, 12.0));
            let at = down.first().unwrap().0;
            let up = run(&mut l, t0, at + 1..at + 60, |_| net(20.0, 30.0));
            let back = up.first().unwrap().0;
            // 내리고 처음 1초는 아직 좋은 숫자가 아니었으므로 그다음부터 센다
            waits.push(back - at);
            t = back + 1;
        }
        assert_eq!(waits, [4, 7, 13, 25, 25, 25]);
        // 올린 뒤 20초 넘게 버티면 처음(3초)으로 돌아온다
        run(&mut l, t0, t..t + 25, |_| net(20.0, 60.0));
        let down = run(&mut l, t0, t + 25..t + 35, |_| net(2.0, 12.0));
        let at = down.first().unwrap().0;
        let up = run(&mut l, t0, at + 1..at + 60, |_| net(20.0, 30.0));
        assert_eq!(up.first().unwrap().0 - at, 4);
    }

    #[test]
    fn stalls_every_few_seconds_do_not_make_it_flicker() {
        // 사용자의 와이파이처럼 5초마다 1초쯤 멈추는 망: 멈춘 순간엔 여유가 1Mbps로 떨어진다.
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 30.0);
        let changes = run(&mut l, t0, 0..120, |t| {
            if t % 5 == 0 {
                net(1.0, 5.0)
            } else {
                net(4.0, 22.0)
            }
        });
        // 그 망이 감당하는 720p로 한 번 내리고, 멈춤 때마다 오르내리지 않는다
        assert_eq!(changes, [(2, Some(720))]);
    }

    #[test]
    fn a_stuck_frame_limit_is_restarted_now_and_then() {
        // 여유는 지금 크기를 감당하는데 libwebrtc가 "대역폭 때문"이라며 프레임을 묶어 둔다.
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 30.0);
        let stuck = net(8.0, 19.0);
        let mut at = Vec::new();
        for t in 0..40 {
            assert!(!l.sample(t0 + SEC * t, stuck), "해상도는 그대로");
            if l.take_unstick() {
                at.push(t);
            }
        }
        // 4초 넘게 묶여 있으면 새로 시작하고, 그 뒤로는 15초마다 한 번
        assert_eq!(at, [4, 19, 34]);
        // 여유가 모자라면 묶인 게 아니라 망이 약한 것이다 (그때는 내린다)
        let mut l = Ladder::new(1080, 30.0);
        for t in 0..30 {
            l.sample(t0 + SEC * t, net(0.5, 19.0));
            assert!(!l.take_unstick());
        }
        // 프레임이 괜찮으면 아무것도 안 한다
        let mut l = Ladder::new(1080, 30.0);
        for t in 0..30 {
            l.sample(t0 + SEC * t, net(8.0, 29.0));
            assert!(!l.take_unstick());
        }
    }

    #[test]
    fn the_notice_drops_at_once_and_rises_slowly() {
        let t0 = Instant::now();
        let mut l = Ladder::new(1080, 60.0);
        let mut notes = Vec::new();
        for t in 0..60u64 {
            let s = match t {
                0..10 => net(3.0, 20.0),   // 720p로
                10..20 => net(1.0, 8.0),   // 540p로
                20..40 => net(20.0, 30.0), // 원래 크기로
                _ => net(20.0, 60.0),
            };
            l.sample(t0 + SEC * t as u32, s);
            if let Some(n) = l.notice(t0 + SEC * t as u32) {
                notes.push((t, n));
            }
        }
        // 내려갈 때는 바뀌자마자, 원래 크기로 돌아온 것은 4초 이어진 뒤에
        assert_eq!(notes, [(2, Some(720)), (13, Some(540)), (27, None)]);
    }

    #[test]
    fn numbers_come_from_the_video_being_sent() {
        let stats = |limited: &str| CallStats {
            video_send: Some(VideoSendStats {
                width: 1920,
                height: 1080,
                fps: 12.0,
                bitrate_bps: 1.5e6,
                bitrate_known: true,
                limited_by: limited.into(),
                ..VideoSendStats::default()
            }),
            available_outgoing_bps: Some(1.8e6),
            ..CallStats::default()
        };
        assert_eq!(
            Sample::from_stats(&stats("대역폭"), 3e6),
            Some(Sample {
                bandwidth_limited: true,
                cpu_limited: false,
                captured_fps: None,
                fps: 12.0,
                bitrate_bps: 1.5e6,
                headroom_bps: Some(1.8e6),
                cap_bps: 3e6,
            })
        );
        assert!(
            !Sample::from_stats(&stats("CPU"), 3e6)
                .unwrap()
                .bandwidth_limited
        );
        assert_eq!(Sample::from_stats(&CallStats::default(), 3e6), None);
    }
}
