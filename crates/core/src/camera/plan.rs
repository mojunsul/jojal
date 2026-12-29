//! 친구마다 내 카메라를 얼마나 크게 보낼지.
//!
//! 보는 앱이 화면에 그리는 크기를 알려 주면([`crate::call::CallHandle::set_camera_view`]) 그만큼만
//! 보낸다. 연결마다 따로 압축하므로, 작게 보는 사람이 많을수록 업로드와 CPU가 함께 준다.

use super::MAX_SIZE;

/// 보내는 크기 (세로 픽셀)와 30fps에서 쓸 가장 큰 비트레이트. 큰 것부터.
pub const STEPS: [(u32, u64); 4] = [
    (720, 1_500_000),
    (540, 900_000),
    (360, 500_000),
    (180, 150_000),
];
/// 모두에게 보내는 카메라를 합친 가장 큰 비트레이트.
pub const TOTAL_BPS: u64 = 6_000_000;
/// 보는 앱이 크기를 알려 주지 않았을 때 부탁할 크기.
pub const DEFAULT_VIEW: u32 = 360;
/// 내 화면을 함께 공유할 때의 가장 큰 크기. 그때 얼굴은 화면 옆에 작게 있다.
const BESIDE_SHARE: u32 = 360;
/// 화면을 공유하는데 연결의 여유가 이보다 적으면 카메라를 가장 작게 보내 화면을 지킨다.
const TIGHT_BPS: f64 = 2_500_000.0;
/// 적다고 본 뒤에는 이만큼 늘어야 풀린 것으로 본다. 경계에서 크기가 오락가락하지 않게 한다.
const ROOMY_BPS: f64 = 3_500_000.0;
/// 비트레이트를 나눈 몫이 그 크기에 필요한 것의 이 비율보다 적으면 크기를 줄인다.
const ENOUGH: f64 = 0.7;

/// 한 연결로 보내는 카메라.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sending {
    pub height: u32,
    pub max_bps: u64,
}

/// 한 연결의 사정.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Link {
    /// 보는 앱이 부탁한 세로 크기. 0이면 보지 않는다.
    pub want: u32,
    /// 내 카메라를 보고 있는 사람 수
    pub viewers: usize,
    /// 내 화면도 공유하는 중인지
    pub sharing: bool,
    /// TURN(서버 PC)을 거치는지
    pub relayed: bool,
    /// 화면을 보내고 남는 업로드가 적은지 ([`is_tight`])
    pub tight: bool,
}

/// 혼잡 제어가 잰 업로드 여유가 화면과 카메라를 함께 보내기에 적은지. `was`는 바로 전의 답.
pub fn is_tight(was: bool, room_bps: f64) -> bool {
    room_bps < if was { ROOMY_BPS } else { TIGHT_BPS }
}

/// 이 연결로 보낼 크기. 보내지 않으면 `None`.
pub fn sending(link: Link) -> Option<Sending> {
    if link.want == 0 {
        return None;
    }
    let mut most = MAX_SIZE.1;
    if link.sharing || link.relayed {
        most = BESIDE_SHARE;
    }
    if link.sharing && link.tight {
        most = 0;
    }
    let share = TOTAL_BPS / link.viewers.max(1) as u64;
    let step = |(height, bps): (u32, u64)| Sending {
        height,
        max_bps: bps.min(share),
    };
    // 부탁한 크기를 덮는 가장 작은 단계
    let asked = STEPS
        .iter()
        .rposition(|(height, _)| *height >= link.want)
        .unwrap_or(0);
    let fits = |(height, bps): &(u32, u64)| *height <= most && share as f64 >= *bps as f64 * ENOUGH;
    let chosen = STEPS[asked..].iter().copied().find(fits);
    Some(step(chosen.unwrap_or(STEPS[STEPS.len() - 1])))
}

/// 화면에 그리는 세로 픽셀을 부탁할 크기로 바꾼다. 조금 모자란 것은 키워서 그려도 티가 나지 않는다.
pub fn view_for(pixels: u32) -> u32 {
    if pixels == 0 {
        return 0;
    }
    STEPS
        .iter()
        .rev()
        .map(|(height, _)| *height)
        .find(|height| pixels.saturating_mul(4) <= height * 5)
        .unwrap_or(MAX_SIZE.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(want: u32, viewers: usize) -> Link {
        Link {
            want,
            viewers,
            sharing: false,
            relayed: false,
            tight: false,
        }
    }

    fn got(link: Link) -> (u32, u64) {
        let s = sending(link).unwrap();
        (s.height, s.max_bps)
    }

    #[test]
    fn a_friend_gets_the_size_they_draw() {
        for (want, sent) in [
            (720, (720, 1_500_000)),
            (540, (540, 900_000)),
            (360, (360, 500_000)),
            (180, (180, 150_000)),
            // 모르는 크기는 그것을 덮는 단계로
            (400, (540, 900_000)),
            (1, (180, 150_000)),
            (u32::MAX, (720, 1_500_000)),
        ] {
            assert_eq!(got(link(want, 1)), sent, "{want}");
        }
        assert_eq!(
            sending(link(0, 3)),
            None,
            "보지 않는 사람에게는 보내지 않는다"
        );
    }

    #[test]
    fn everyone_together_stays_within_the_total() {
        for viewers in 1..=7 {
            for want in [180, 360, 540, 720] {
                let (_, bps) = got(link(want, viewers));
                assert!(
                    bps * viewers as u64 <= TOTAL_BPS,
                    "{viewers}명 {want}: {bps}"
                );
            }
        }
        assert_eq!(
            got(link(720, 4)),
            (720, 1_500_000),
            "다섯 명 통화까지는 줄지 않는다"
        );
        assert_eq!(got(link(720, 5)), (720, 1_200_000));
        // 나눈 몫으로 720p가 모자라면 크기도 줄인다
        assert_eq!(got(link(720, 7)), (540, 857_142));
        assert_eq!(got(link(360, 7)), (360, 500_000));
    }

    #[test]
    fn the_screen_comes_first() {
        let beside = |want, tight| {
            got(Link {
                sharing: true,
                tight,
                ..link(want, 2)
            })
        };
        assert_eq!(beside(720, false), (360, 500_000));
        assert_eq!(beside(180, false), (180, 150_000));
        assert_eq!(beside(360, true), (180, 150_000), "여유가 없으면 화면부터");
        // 공유하지 않으면 여유는 libwebrtc가 알아서 맞춘다
        let alone = Link {
            tight: true,
            ..link(720, 1)
        };
        assert_eq!(got(alone), (720, 1_500_000));
    }

    #[test]
    fn room_is_judged_without_flapping() {
        assert!(is_tight(false, 2e6) && is_tight(true, 2e6));
        assert!(!is_tight(false, 3e6), "처음부터 이만큼이면 넉넉하다");
        assert!(is_tight(true, 3e6), "한 번 모자랐으면 더 늘어야 풀린다");
        assert!(!is_tight(true, 4e6) && !is_tight(false, 4e6));
    }

    #[test]
    fn the_home_server_carries_only_small_cameras() {
        let relayed = Link {
            relayed: true,
            ..link(720, 1)
        };
        assert_eq!(got(relayed), (360, 500_000));
    }

    #[test]
    fn asked_size_follows_the_drawn_size() {
        for (pixels, view) in [
            (0, 0),
            (60, 180),
            (180, 180),
            // 25%까지는 키워 그린다
            (225, 180),
            (226, 360),
            (450, 360),
            (451, 540),
            (675, 540),
            (676, 720),
            (2000, 720),
        ] {
            assert_eq!(view_for(pixels), view, "{pixels}");
        }
    }
}
