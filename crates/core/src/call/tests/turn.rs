//! 한 통화에서 한 사람만 화면을 공유한다. 번호는 이슈 #215의 완료 조건이다.

use super::*;

/// 이 시각에 시작했다는 알림.
fn began(since: u64) -> ControlMessage {
    ControlMessage::Share {
        sharing: true,
        since: Some(since),
    }
}

fn busy(winner: &PublicKey, since: u64) -> ControlMessage {
    ControlMessage::ShareBusy {
        key: winner.to_string(),
        since,
    }
}

fn shares(name: &str, sharing: bool) -> String {
    format!("RemoteShare {{ name: {name:?}, sharing: {sharing} }}")
}

fn gave_way(who: &str) -> String {
    format!("ShareStopped {{ reason: Some(\"{who}이 먼저 공유하고 있어요\") }}")
}

fn screen() -> CaptureConfig {
    CaptureConfig {
        target: CaptureTarget::TestPattern {
            width: 64,
            height: 64,
        },
        fps: 5,
        ..CaptureConfig::default()
    }
}

fn started() -> CaptureEvent {
    CaptureEvent::Started {
        width: 64,
        height: 64,
    }
}

/// 버튼을 눌러 캡처를 띄운 데까지 (손잡이가 하는 일). `picking`이면 macOS 고르기 화면이 떠 있다.
fn open(s: &mut Side, picking: bool) {
    s.e.on_share_opening(picking);
    s.e.share.start(screen(), |_| {}, |_| {}).unwrap();
    s.e.on_share_opened(Some(5));
}

/// 공유하고 있는 나. 시작한 시각을 돌려준다.
fn share(s: &mut Side) -> u64 {
    open(s, false);
    s.e.on_capture_event(started());
    s.events();
    s.control();
    assert!(s.e.sharing);
    s.e.turn.mine().unwrap()
}

fn idle(s: &Side) -> bool {
    !s.e.sharing && !s.e.share.is_sharing() && s.e.turn.mine().is_none()
}

// 1, 2
#[tokio::test]
async fn nobody_starts_while_a_friend_shares() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    assert_eq!(s.e.share.taken_by(), None);
    s.hear(a, began(100)).await;
    assert_eq!(s.log(), [shares("가", true)]);
    assert_eq!(s.e.share.taken_by().as_deref(), Some("가"));
    // 손잡이가 막기 전에 이미 띄운 캡처도 공유가 되지 않는다
    open(&mut s, false);
    assert!(idle(&s));
    assert_eq!(s.log(), [gave_way("가 님")]);
    assert_eq!(s.control(), [], "친구들에게는 알리지 않는다");
    s.e.on_capture_event(started());
    assert!(idle(&s) && s.log().is_empty(), "늦게 온 첫 화면 알림");

    s.hear(a, control_share(false)).await;
    assert_eq!(s.log(), [shares("가", false)]);
    assert_eq!(s.e.share.taken_by(), None);
    let mine = share(&mut s);
    // 하던 공유는 나중에 시작한 사람에게 빼앗기지 않는다
    s.hear(b, began(mine + 1)).await;
    assert!(s.e.sharing && s.e.share.is_sharing());
    assert!(s.log().is_empty() && s.control().is_empty());
    assert_eq!(s.e.share.taken_by(), None);
}

// 2
#[tokio::test]
async fn the_turn_is_free_when_the_sharer_is_gone() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    s.hear(a, began(100)).await;
    s.log();
    s.e.on_bye(a);
    assert_eq!(s.e.share.taken_by(), None);
    let log = s.log();
    assert_eq!(log[0], shares("가", false));
    assert_eq!(log.len(), 2, "{log:?}");
    s.hear(b, began(200)).await;
    s.log();
    s.e.on_pc_event(b, PcEvent::State(PeerConnectionState::Failed))
        .await;
    assert_eq!(s.e.share.taken_by(), None);
    share(&mut s);
}

// 3
#[tokio::test]
async fn two_at_once_leave_the_first() {
    for mine_is_first in [true, false] {
        let mut s = Side::new();
        let (a, b) = (s.connected("가"), s.connected("나나"));
        let mine = share(&mut s);
        let theirs = if mine_is_first { mine + 1 } else { mine - 1 };
        s.hear(a, began(theirs)).await;
        if mine_is_first {
            assert!(s.e.sharing && s.log().is_empty());
            continue;
        }
        assert!(idle(&s));
        // 까닭이 마지막에 와야 상태 줄에 남는다
        assert_eq!(s.log(), [shares("가", true), gave_way("가 님")]);
        let told = s.control();
        assert_eq!(told.len(), 2);
        for k in [a, b] {
            assert!(told.contains(&(k, control_share(false))));
        }
        assert_eq!(s.e.share.taken_by().as_deref(), Some("가"));
    }
}

// 3
#[tokio::test]
async fn the_same_moment_is_settled_by_keys() {
    let [low, high] = identities();
    let (kl, kh) = (low.public_key(), high.public_key());
    let (mut l, mut h) = (Side::with(low, config()), Side::with(high, config()));
    l.friend_with("큰쪽", kh);
    l.session(kh, true);
    h.friend_with("작은쪽", kl);
    h.session(kl, true);
    share(&mut l);
    share(&mut h);
    l.e.turn.start_mine(500);
    h.e.turn.start_mine(500);
    l.hear(kh, began(500)).await;
    h.hear(kl, began(500)).await;
    assert!(l.e.sharing && idle(&h));
}

// 3: 보기만 하는 사람도 같은 사람을 본다
#[tokio::test]
async fn viewers_show_one_person_whatever_comes_first() {
    for early_first in [true, false] {
        let mut s = Side::new();
        let (a, b) = (s.connected("가"), s.connected("나나"));
        if early_first {
            s.hear(a, began(100)).await;
            s.hear(b, began(101)).await;
            assert_eq!(s.log(), [shares("가", true)]);
        } else {
            s.hear(b, began(101)).await;
            s.hear(a, began(100)).await;
            let seen = [
                shares("나나", true),
                shares("나나", false),
                shares("가", true),
            ];
            assert_eq!(s.log(), seen);
        }
        s.hear(b, control_share(false)).await;
        assert!(s.log().is_empty(), "보이지 않던 공유가 끝남");
        assert_eq!(s.e.share.taken_by().as_deref(), Some("가"));
    }
}

// 4
#[tokio::test]
async fn someone_who_comes_later_learns_who_shares_since_when() {
    let mut s = Side::new();
    let mine = share(&mut s);
    let a = s.connected("가");
    s.e.on_pc_event(a, PcEvent::ControlOpen).await;
    assert!(s.control().contains(&(a, began(mine))));
    // 이어지기 전에 미리 시작한 사람도 내 공유를 밀어내지 못한다
    s.hear(a, began(mine + 1000)).await;
    assert!(s.e.sharing);
}

// 5
#[tokio::test]
async fn a_viewer_tells_the_later_sharer_about_the_first() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    s.hear(a, began(100)).await;
    s.hear(b, began(200)).await;
    assert_eq!(s.control(), [(b, busy(&a, 100))]);
    // 여전히 공유한다고 하면 모르는 것이니 다시 알린다
    s.hear(b, began(200)).await;
    assert_eq!(s.control(), [(b, busy(&a, 100))]);
    s.hear(b, control_share(false)).await;
    // 옛 앱은 알아듣지 못하니 알리지 않는다
    s.hear(b, control_share(true)).await;
    assert_eq!(s.control(), []);
}

// 5
#[tokio::test]
async fn a_sharer_stops_for_someone_they_cannot_see() {
    let mut s = Side::new();
    let a = s.connected("가");
    let stranger = key();
    let apart = s.friend("다");
    s.hear(a, busy(&stranger, 1)).await;
    assert!(s.log().is_empty(), "공유하지 않을 때");
    for (winner, who) in [(stranger, "다른 사람"), (apart, "다 님")] {
        let mine = share(&mut s);
        s.hear(a, busy(&winner, mine + 1)).await;
        s.hear(a, busy(&s.e.me.clone(), 1)).await;
        s.hear(
            a,
            ControlMessage::ShareBusy {
                key: "깨짐".into(),
                since: 1,
            },
        )
        .await;
        assert!(s.e.sharing, "내가 먼저였으면 그대로");
        s.hear(a, busy(&winner, mine - 1)).await;
        assert!(idle(&s));
        assert_eq!(s.log(), [gave_way(who)]);
        assert_eq!(s.control(), [(a, control_share(false))]);
        assert_eq!(s.e.share.taken_by(), None, "보이지 않는 사람은 막지 못한다");
    }
    // 이어진 사람의 공유는 직접 안다. 이미 멈춘 것을 친구가 아직 모를 수 있다
    let b = s.connected("나나");
    let mine = share(&mut s);
    s.hear(a, busy(&b, mine - 1)).await;
    assert!(s.e.sharing);
}

// 6
#[tokio::test]
async fn picking_on_a_mac_is_not_sharing_yet() {
    let mut s = Side::new();
    let a = s.connected("가");
    open(&mut s, true);
    assert!(!s.e.sharing && s.e.share.is_sharing());
    assert!(
        s.control().is_empty(),
        "고르는 동안은 다른 사람을 막지 않는다"
    );
    s.e.on_capture_event(started());
    assert!(s.e.sharing);
    let mine = s.e.turn.mine().unwrap();
    assert_eq!(s.control().last(), Some(&(a, began(mine))));
    assert_eq!(s.log(), ["ShareStarted { width: 64, height: 64 }"]);
    s.e.on_share_ended(None);
    assert!(!s.e.sharing);
    s.log();
    s.e.share.stop();

    // 고르는 중에 다른 사람이 시작하면 고르기를 닫는다
    s.control();
    open(&mut s, true);
    s.hear(a, began(1)).await;
    assert!(idle(&s));
    assert_eq!(s.log(), [shares("가", true), gave_way("가 님")]);
    s.e.on_capture_event(started());
    assert!(idle(&s) && s.log().is_empty() && s.control().is_empty());
    s.hear(a, control_share(false)).await;
    s.e.on_capture_event(started());
    assert!(idle(&s), "버린 고르기의 늦은 알림으로 시작하지 않는다");
    s.log();

    // 고르다 말거나 그만두면 화면이 원래대로 돌아온다
    open(&mut s, true);
    s.e.on_capture_event(CaptureEvent::Failed("고르지 않음".into()));
    open(&mut s, true);
    s.e.share.stop();
    s.e.on_share_ended(None);
    s.e.on_share_ended(None);
    assert_eq!(
        s.log(),
        [
            r#"ShareStopped { reason: Some("고르지 않음") }"#,
            "ShareStopped { reason: None }"
        ]
    );
    assert!(s.control().is_empty() && idle(&s));
}

/// 캡처가 뜨자마자 끝나면, 떴다는 알림이 끝났다는 알림보다 늦게 온다.
/// 이때 공유 중으로 남으면 아무도 공유하지 못한다.
#[tokio::test]
async fn a_capture_that_ends_at_once_does_not_hold_the_turn() {
    let mut s = Side::new();
    s.connected("가");
    s.e.on_share_opening(false);
    s.e.on_capture_event(CaptureEvent::Failed("창이 닫힘".into()));
    s.e.share.start(screen(), |_| {}, |_| {}).unwrap();
    s.e.on_share_opened(Some(5));
    assert!(idle(&s) && s.control().is_empty());
    assert_eq!(s.log(), [r#"ShareStopped { reason: Some("창이 닫힘") }"#]);
    share(&mut s);
}

// 7
#[tokio::test]
async fn giving_way_ends_the_forwarding_too() {
    let (mut s, a, b) = sharer(Some(4)).await;
    s.hear(a, uplink(10, UplinkBasis::Measured)).await;
    assert!(s.e.planner.current().is_some());
    s.s(&b).direct_paused = true;
    let mine = s.e.turn.mine().unwrap();
    s.hear(b, began(mine - 1)).await;
    assert!(idle(&s) && s.e.planner.current().is_none() && !s.e.capacity_forward);
    assert!(!s.s(&b).direct_paused || s.s(&b).video_sender.is_none());
}

// 8
#[tokio::test]
async fn an_old_app_blocks_but_does_not_take_over() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    s.hear(a, control_share(true)).await;
    assert_eq!(s.e.share.taken_by().as_deref(), Some("가"));
    open(&mut s, false);
    assert!(idle(&s));
    s.hear(a, control_share(false)).await;
    s.log();
    share(&mut s);
    s.hear(b, control_share(true)).await;
    assert!(s.e.sharing && s.log().is_empty(), "하던 공유가 그대로");
    s.s(&b).ladder = None;
    s.hear(b, ControlMessage::ShareLowered { height: Some(720) })
        .await;
    assert!(s.log().is_empty(), "보이지 않는 화면의 안내는 없다");
    // 내가 멈추면 그제야 보인다
    s.e.share.stop();
    s.e.on_share_ended(None);
    assert_eq!(
        s.log(),
        [
            "ShareStopped { reason: None }".to_owned(),
            shares("나나", true)
        ]
    );
}

#[tokio::test]
async fn the_handle_refuses_while_a_friend_shares() {
    let (h, mut rx) = handle();
    h.share.set_taken_by(Some("지우".into()));
    let e = h.start_share(screen()).unwrap_err();
    assert_eq!(e.to_string(), "지우 님이 공유하고 있어요");
    assert!(rx.try_recv().is_err() && !h.is_sharing());
    h.share.set_taken_by(None);
    h.start_share(screen()).unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(Command::ShareOpening { picking: false })
    ));
    // 설정을 바꿔 다시 시작하지 못하면 앞의 공유도 끝난 것이다
    while rx.try_recv().is_ok() {}
    let bad = CaptureConfig { fps: 0, ..screen() };
    assert!(h.start_share(bad.clone()).is_err());
    let last = std::iter::from_fn(|| rx.try_recv().ok()).last();
    assert!(matches!(
        last,
        Some(Command::ShareChanged { sharing: false, .. })
    ));
    assert!(h.start_share(bad).is_err());
    let last = std::iter::from_fn(|| rx.try_recv().ok()).last();
    assert!(matches!(last, Some(Command::ShareOpening { .. })));
}

// 1과 공유 소리 크기(이슈 #209)의 4: 소리가 있는지는 화면에 나오는 사람의 것만 알린다.
#[tokio::test]
async fn only_the_shown_share_says_whether_it_has_sound() {
    let mut s = Side::new();
    let (a, b) = (s.connected("가"), s.connected("나나"));
    let sound = |name: &str, on: bool| format!("RemoteShareSound {{ name: {name:?}, on: {on} }}");
    s.hear(a, control_sound(true)).await;
    s.hear(a, began(100)).await;
    assert_eq!(s.log(), [sound("가", true), shares("가", true)]);
    s.hear(b, control_sound(false)).await;
    s.hear(b, began(200)).await;
    assert!(s.log().is_empty(), "먼저 시작한 사람이 있다");
    s.hear(a, control_share(false)).await;
    assert_eq!(
        s.log(),
        [
            shares("가", false),
            sound("나나", false),
            shares("나나", true)
        ]
    );
    s.hear(b, control_sound(true)).await;
    assert_eq!(s.log(), [sound("나나", true)]);
}
