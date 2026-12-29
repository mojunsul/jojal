//! 화면 공유 차례: 한 통화에서 한 사람만 공유한다 (이슈 #215).
//!
//! 서버가 정해 주지 않는다. 공유하는 사람은 언제 시작했는지를 함께 알리고, 모두가 같은 규칙으로
//! 한 사람을 고른다: **가장 먼저 시작한 사람**, 시각까지 같으면 공개키가 작은 사람. 시작한 시각은
//! 공유하는 동안 바뀌지 않으므로, 알림이 어떤 순서로 오든 모두의 컴퓨터가 같은 사람을 고른다.
//!
//! 남이 공유하는 것을 알면 시작하지 못하게 막으므로([`crate::call::CallHandle::start_share`]),
//! 둘이 겹치는 것은 서로의 알림이 닿기 전에 시작했을 때뿐이다. 이때 밀린 쪽이 스스로 멈춘다.
//!
//! 시각은 각자의 시계다. 시계가 어긋난 만큼 가까운 때에 겹치면 조금 늦게 누른 쪽이 남을 수 있지만,
//! 그래도 모두가 같은 사람을 고른다.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// 공유를 시작한 시각 (1970년부터 밀리초).
pub(crate) type Since = u64;

pub(crate) fn now_ms() -> Since {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Debug, Clone, Copy)]
struct Claim<K> {
    since: Since,
    /// 시작한 시각을 알려 주지 않는 옛 앱. 이 규칙을 모르므로 밀려도 멈추지 않는다.
    old_app: bool,
    /// 이 사람에게 밀렸다고 이미 알려 준 상대
    told: Option<K>,
}

/// 지금 공유한다고 알린 사람들.
#[derive(Debug)]
pub(crate) struct ShareTurn<K> {
    me: K,
    mine: Option<Since>,
    others: BTreeMap<K, Claim<K>>,
}

impl<K: Copy + Ord> ShareTurn<K> {
    pub(crate) fn new(me: K) -> Self {
        Self {
            me,
            mine: None,
            others: BTreeMap::new(),
        }
    }

    /// 내가 공유를 시작함.
    pub(crate) fn start_mine(&mut self, now: Since) {
        self.mine = Some(now);
    }

    pub(crate) fn stop_mine(&mut self) {
        self.mine = None;
    }

    /// 내가 공유를 시작한 시각 (공유 중일 때만).
    pub(crate) fn mine(&self) -> Option<Since> {
        self.mine
    }

    /// 친구가 공유한다고 알림. 옛 앱은 `since`가 없다: 처음 들은 때를 쓰되, 이미 하던 공유를
    /// 밀어내지 않게 지금 있는 누구보다 뒤로 둔다.
    pub(crate) fn start(&mut self, who: K, since: Option<Since>, now: Since) {
        let old_app = since.is_none();
        if old_app && self.others.get(&who).is_some_and(|c| c.old_app) {
            return;
        }
        let since = since.unwrap_or_else(|| {
            let last = self.others.values().map(|c| c.since).chain(self.mine).max();
            last.map_or(now, |last| now.max(last.saturating_add(1)))
        });
        let told = None;
        self.others.insert(
            who,
            Claim {
                since,
                old_app,
                told,
            },
        );
    }

    /// 친구가 공유를 멈추거나 나감.
    pub(crate) fn stop(&mut self, who: &K) {
        self.others.remove(who);
    }

    /// 친구가 공유한다고 알려 왔는지 (밀렸더라도).
    pub(crate) fn has(&self, who: &K) -> bool {
        self.others.contains_key(who)
    }

    /// 차례를 가진 사람과 시작한 시각.
    fn first(&self) -> Option<(Since, K)> {
        let others = self.others.iter().map(|(k, c)| (c.since, *k));
        others.chain(self.mine.map(|s| (s, self.me))).min()
    }

    /// 차례를 가진 친구와 시작한 시각. 아무도 공유하지 않거나 내 차례면 없다.
    pub(crate) fn friend(&self) -> Option<(Since, K)> {
        self.first().filter(|(_, k)| *k != self.me)
    }

    /// 내 공유가 이 사람에게 밀리는지.
    pub(crate) fn loses_to(&self, since: Since, who: K) -> bool {
        self.mine.is_some_and(|mine| (since, who) < (mine, self.me))
    }

    /// 밀렸는데 모를 수 있는 친구들. 한 사람에게 한 번씩만 돌려준다.
    pub(crate) fn losers_to_tell(&mut self) -> Vec<K> {
        let Some((_, winner)) = self.friend() else {
            return vec![];
        };
        let mut losers = vec![];
        for (k, c) in &mut self.others {
            if *k != winner && !c.old_app && c.told != Some(winner) {
                c.told = Some(winner);
                losers.push(*k);
            }
        }
        losers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u8 = 5;

    fn friend(t: &ShareTurn<u8>) -> Option<u8> {
        t.friend().map(|(_, k)| k)
    }

    #[test]
    fn the_first_to_start_keeps_the_turn() {
        let mut t = ShareTurn::new(ME);
        assert_eq!(friend(&t), None);
        t.start(7, Some(100), 0);
        t.start(1, Some(200), 0);
        assert_eq!(friend(&t), Some(7), "나중에 시작한 사람이 빼앗지 못한다");
        assert!(t.has(&1) && !t.has(&2));
        t.stop(&7);
        assert_eq!(friend(&t), Some(1));
        t.stop(&1);
        assert_eq!(friend(&t), None);
        // 내가 먼저면 보여 줄 친구가 없다
        t.start_mine(300);
        t.start(7, Some(301), 0);
        assert_eq!((friend(&t), t.mine()), (None, Some(300)));
        t.stop_mine();
        assert_eq!((friend(&t), t.mine()), (Some(7), None));
    }

    #[test]
    fn everyone_picks_the_same_person_in_any_order() {
        // 셋이 겹쳤다. 1과 3은 시각까지 같다.
        let claims = [(1u8, 100), (2, 101), (3, 100)];
        for order in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            // 보기만 하는 사람
            let mut viewer = ShareTurn::new(ME);
            for i in order {
                viewer.start(claims[i].0, Some(claims[i].1), 999);
            }
            assert_eq!(friend(&viewer), Some(1));
        }
        for (me, mine) in claims {
            let mut t = ShareTurn::new(me);
            t.start_mine(mine);
            for (k, since) in claims.into_iter().filter(|(k, _)| *k != me) {
                t.start(k, Some(since), 999);
            }
            assert_eq!(friend(&t), (me != 1).then_some(1), "{me}의 컴퓨터");
        }
    }

    #[test]
    fn an_old_app_never_pushes_out_a_running_share() {
        // 옛 앱은 시작한 시각을 알려 주지 않는다. 내 시계가 느려도 하던 공유가 남는다.
        let mut t = ShareTurn::new(ME);
        t.start(1, Some(1000), 0);
        t.start(2, None, 10);
        t.start(3, None, 10);
        assert_eq!(friend(&t), Some(1));
        t.stop(&1);
        assert_eq!(friend(&t), Some(2), "옛 앱끼리는 먼저 들은 사람");
        t.start(2, None, 5000);
        assert_eq!(friend(&t), Some(2), "같은 말을 다시 들어도 차례가 그대로");
        let mut t = ShareTurn::new(ME);
        t.start_mine(1000);
        t.start(1, None, 10);
        assert_eq!(friend(&t), None, "내 공유도 밀리지 않는다");
        // 먼저 하고 있던 옛 앱은 차례를 갖는다
        let mut t = ShareTurn::new(ME);
        t.start(1, None, 10);
        assert_eq!(t.friend(), Some((10, 1)));
        t.start(2, Some(20), 20);
        assert_eq!(friend(&t), Some(1));
    }

    #[test]
    fn losers_are_told_once_for_each_winner() {
        let mut t = ShareTurn::new(ME);
        t.start(2, Some(200), 0);
        assert!(
            t.losers_to_tell().is_empty(),
            "한 사람뿐이면 알릴 것이 없다"
        );
        t.start(3, Some(150), 0);
        t.start(4, None, 0);
        assert_eq!(t.losers_to_tell(), [2], "옛 앱은 알아듣지 못한다");
        assert!(t.losers_to_tell().is_empty(), "한 번만");
        t.start(1, Some(100), 0);
        assert_eq!(t.losers_to_tell(), [2, 3], "이긴 사람이 바뀌면 다시");
        // 다시 시작했다가 또 밀리면 다시 알린다
        t.stop(&3);
        t.start(3, Some(300), 0);
        assert_eq!(t.losers_to_tell(), [3]);
        // 내 차례면 상대가 내 알림을 직접 받으므로 따로 알리지 않는다
        let mut t = ShareTurn::new(ME);
        t.start_mine(1);
        t.start(2, Some(2), 0);
        assert!(t.losers_to_tell().is_empty());
    }

    #[test]
    fn a_warning_counts_only_when_i_am_later() {
        let mut t = ShareTurn::new(ME);
        assert!(!t.loses_to(1, 9), "공유하지 않으면 밀릴 것도 없다");
        t.start_mine(100);
        assert!(t.loses_to(99, 9) && !t.loses_to(101, 1));
        assert!(
            t.loses_to(100, 4) && !t.loses_to(100, 6),
            "같은 시각이면 공개키"
        );
    }
}
