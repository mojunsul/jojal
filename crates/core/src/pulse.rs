//! 이어진 친구에게서 패킷이 오고 있는지 본다.
//!
//! libwebrtc는 상대가 사라져도 15초쯤 지나야 연결이 실패했다고 한다. 서버가 그 친구와 끊겼다고 알렸을 때
//! (#236), 통화는 멀쩡한데 서버와만 끊긴 것인지 앱이 꺼진 것인지는 받은 패킷으로 훨씬 빨리 안다.

use std::time::{Duration, Instant};

use libwebrtc::stats::RtcStats;

/// 소리가 오던 연결이 이만큼 조용하면 끊긴 것이다. 소리는 음소거를 해도 1초에 50번 온다.
const STEADY_SILENCE: Duration = Duration::from_millis(1500);
/// 소리가 오지 않던 연결. 연결이 살아 있는지 묻는 패킷만 2~3초에 한 번 온다.
const SPARSE_SILENCE: Duration = Duration::from_secs(6);
/// 1초에 이만큼 오면 소리가 오는 것으로 본다.
const STEADY_RATE: f64 = 10.0;

/// 연결 하나에서 지금까지 받은 패킷 수. 연결을 확인하는 패킷(STUN)도 센다.
pub(crate) fn heard(stats: &[RtcStats]) -> u64 {
    stats
        .iter()
        .map(|s| match s {
            RtcStats::Transport(t) => t.transport.packets_received,
            RtcStats::CandidatePair(c) => {
                c.candidate_pair.requests_received + c.candidate_pair.responses_received
            }
            _ => 0,
        })
        .sum()
}

/// 친구 연결 하나의 맥박.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pulse {
    count: Option<u64>,
    read_at: Instant,
    heard_at: Instant,
    steady: bool,
}

impl Pulse {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            count: None,
            read_at: now,
            heard_at: now,
            steady: false,
        }
    }

    /// `now`에 읽은 패킷 수를 적는다.
    pub(crate) fn read(&mut self, now: Instant, count: u64) {
        if self.count != Some(count) {
            if let Some(old) = self.count {
                let secs = now.saturating_duration_since(self.read_at).as_secs_f64();
                self.steady = count.saturating_sub(old) as f64 >= STEADY_RATE * secs;
            }
            self.count = Some(count);
            self.heard_at = now;
        }
        self.read_at = now;
    }

    /// 끊긴 것으로 볼 만큼 조용한지. `patience`는 그보다 더 기다려 줄 시간이다.
    pub(crate) fn stopped(&self, now: Instant, patience: Duration) -> bool {
        let limit = if self.steady {
            STEADY_SILENCE
        } else {
            SPARSE_SILENCE
        };
        now.saturating_duration_since(self.heard_at) >= limit + patience
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// 0.5초마다 읽은 숫자들을 적고, 마지막으로 읽은 때부터 얼마 뒤에 끊긴 것으로 보는지.
    fn gives_up_after(counts: &[u64]) -> Duration {
        let t0 = Instant::now();
        let mut pulse = Pulse::new(t0);
        let mut now = t0;
        for c in counts {
            now += 500 * MS;
            pulse.read(now, *c);
        }
        let mut quiet = Duration::ZERO;
        while !pulse.stopped(now + quiet, Duration::ZERO) {
            quiet += 100 * MS;
            pulse.read(now + quiet, *counts.last().unwrap());
        }
        assert!(!pulse.stopped(now + quiet, 1000 * MS));
        assert!(pulse.stopped(now + quiet + 1000 * MS, 1000 * MS));
        quiet
    }

    #[test]
    fn a_connection_with_sound_is_given_up_quickly() {
        assert_eq!(gives_up_after(&[0, 25, 50, 75]), 1500 * MS);
    }

    #[test]
    fn a_connection_without_sound_gets_more_time() {
        assert_eq!(gives_up_after(&[0, 1, 1, 2]), 6000 * MS);
        // 소리가 끊기고 확인 패킷만 오기 시작해도 마찬가지다
        assert_eq!(gives_up_after(&[0, 25, 50, 51]), 6000 * MS);
        // 한 번만 읽어서는 소리가 오는지 모른다
        assert_eq!(gives_up_after(&[500]), 6000 * MS);
    }

    #[test]
    fn packets_of_every_kind_are_counted() {
        let stats: Vec<RtcStats> = serde_json::from_str(
            r#"[{"type":"transport","id":"t","packetsReceived":100},
                {"type":"candidate-pair","id":"p","requestsReceived":3,"responsesReceived":4},
                {"type":"candidate-pair","id":"q","requestsReceived":10,"responsesReceived":20}]"#,
        )
        .unwrap();
        assert_eq!(heard(&stats), 137);
    }
}
