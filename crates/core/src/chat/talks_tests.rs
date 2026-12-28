use std::sync::Mutex;

use super::*;

const T: Duration = Duration::from_secs(1);

/// 앱 하나의 대화. 시간은 손으로 넘기고, 연결은 시험이 대신 이어 준다.
struct Side {
    key: PublicKey,
    dir: tempfile::TempDir,
    talks: Option<Talks>,
    links: Arc<Mutex<Vec<Dialed>>>,
    out: mpsc::UnboundedReceiver<Output>,
    events: mpsc::UnboundedReceiver<LobbyEvent>,
    now: Instant,
}

struct Dialed {
    plan: Plan,
    sent: mpsc::UnboundedReceiver<Vec<u8>>,
}

impl Side {
    fn new() -> Self {
        let mut side = Self {
            key: Identity::generate().unwrap().public_key(),
            dir: tempfile::tempdir().unwrap(),
            talks: None,
            links: Arc::default(),
            out: mpsc::unbounded_channel().1,
            events: mpsc::unbounded_channel().1,
            now: Instant::now(),
        };
        side.start();
        side
    }

    /// 앱을 (다시) 켠다.
    fn start(&mut self) {
        self.talks = None;
        self.links.lock().unwrap().clear();
        let (out_tx, out) = mpsc::unbounded_channel();
        let (ev_tx, events) = mpsc::unbounded_channel();
        let links = self.links.clone();
        let connect: Connect = Box::new(move |plan| {
            let (tx, sent) = mpsc::unbounded_channel();
            links.lock().unwrap().push(Dialed { plan, sent });
            tx
        });
        let store = ChatStore::open(self.dir.path(), &ChatKey([1; 32])).unwrap();
        self.talks = Some(Talks::new(self.key, store, connect, out_tx, ev_tx));
        (self.out, self.events) = (out, events);
    }

    fn put(&mut self, input: Input) {
        let now = self.now;
        self.talks.as_mut().unwrap().on_input(input, now);
    }

    fn friends(&mut self, list: &[(PublicKey, bool)]) {
        self.put(Input::Friends(list.to_vec()));
    }

    fn say(&mut self, to: PublicKey, text: &str) {
        let text = text.to_owned();
        self.put(Input::Say { to, text });
    }

    fn link(&mut self, id: u64, ev: LinkEvent) {
        let now = self.now;
        self.talks.as_mut().unwrap().on_links(vec![(id, ev)], now);
    }

    fn frame(&mut self, id: u64, f: Frame) {
        self.link(id, LinkEvent::Frame(f.encode()));
    }

    /// 시간을 넘긴다. 할 일이 있는 때마다 멈춰서 하게 한다.
    fn wait(&mut self, time: Duration) {
        let until = self.now + time;
        let talks = self.talks.as_mut().unwrap();
        for _ in 0..1000 {
            match talks.deadline() {
                Some(at) if at <= until => {
                    self.now = self.now.max(at);
                    talks.on_time(self.now);
                }
                _ => {
                    self.now = until;
                    return;
                }
            }
        }
        panic!("같은 일을 끝없이 되풀이함");
    }

    /// 지금까지 새로 건 연결.
    fn dialed(&self) -> usize {
        self.links.lock().unwrap().len()
    }

    fn plan(&self) -> Plan {
        self.links.lock().unwrap().last().unwrap().plan.clone()
    }

    /// 마지막 연결로 보낸 것.
    fn sent(&self) -> Vec<Frame> {
        let mut links = self.links.lock().unwrap();
        let link = links.last_mut().unwrap();
        std::iter::from_fn(|| link.sent.try_recv().ok())
            .map(|b| Frame::decode(&b).unwrap())
            .collect()
    }

    /// 마지막 연결을 앱이 아직 쥐고 있는지.
    fn holds_link(&self) -> bool {
        let mut links = self.links.lock().unwrap();
        match links.last_mut().unwrap().sent.try_recv() {
            Err(e) => e == mpsc::error::TryRecvError::Empty,
            Ok(_) => true,
        }
    }

    fn knocks(&mut self) -> Vec<String> {
        let mut rooms = vec![];
        while let Ok(o) = self.out.try_recv() {
            if let Output::Knock { room, .. } = o {
                rooms.push(room);
            }
        }
        rooms
    }

    fn events(&mut self) -> Vec<ChatEvent> {
        std::iter::from_fn(|| self.events.try_recv().ok())
            .filter_map(|e| match e {
                LobbyEvent::Chat(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    fn notices(&mut self) -> Vec<String> {
        std::iter::from_fn(|| self.events.try_recv().ok())
            .filter_map(|e| match e {
                LobbyEvent::Notice(t) => Some(t),
                _ => None,
            })
            .collect()
    }

    /// 대화 전체. (내가 썼는지, 글, 기다리는지)
    fn read(&mut self, friend: PublicKey) -> Vec<(bool, String, bool)> {
        self.events();
        self.put(Input::Open {
            friend,
            limit: 10_000,
        });
        let page = self
            .events()
            .into_iter()
            .find_map(|e| match e {
                ChatEvent::Page { page, .. } => Some(page),
                _ => None,
            })
            .expect("대화");
        page.messages
            .into_iter()
            .map(|m| (m.mine, m.text, m.pending))
            .collect()
    }

    fn texts(&mut self, friend: PublicKey) -> Vec<String> {
        self.read(friend).into_iter().map(|m| m.1).collect()
    }
}

/// 서로 친구이고 둘 다 켜져 있는 두 앱.
fn pair() -> (Side, Side) {
    let (mut a, mut b) = (Side::new(), Side::new());
    a.friends(&[(b.key, true)]);
    b.friends(&[(a.key, true)]);
    (a, b)
}

/// a가 두드린 대로 b를 부르고 둘을 잇는다.
fn join(a: &mut Side, b: &mut Side) {
    let room = a.knocks().pop().expect("두드림");
    // 둘의 시계를 맞춘다
    let now = a.now.max(b.now);
    (a.now, b.now) = (now, now);
    b.put(Input::Knock { from: a.key, room });
    assert_eq!(a.plan().room, b.plan().room);
    let (x, y) = (a.plan().id, b.plan().id);
    a.link(x, LinkEvent::Open);
    b.link(y, LinkEvent::Open);
}

/// 이어진 길로 오가는 것을 모두 나른다. 나른 수를 돌려준다.
fn carry(a: &mut Side, b: &mut Side) -> usize {
    let mut count = 0;
    loop {
        let (x, y) = (a.sent(), b.sent());
        if x.is_empty() && y.is_empty() {
            return count;
        }
        count += x.len() + y.len();
        let (ida, idb) = (a.plan().id, b.plan().id);
        x.into_iter().for_each(|f| b.frame(idb, f));
        y.into_iter().for_each(|f| a.frame(ida, f));
    }
}

fn mine(text: &str, pending: bool) -> (bool, String, bool) {
    (true, text.to_owned(), pending)
}

fn theirs(text: &str) -> (bool, String, bool) {
    (false, text.to_owned(), false)
}

// ── 6. 켜져 있으면 바로 ──

#[test]
fn a_message_reaches_a_friend_who_is_on() {
    let (mut a, mut b) = pair();
    assert_eq!((a.dialed(), b.dialed()), (0, 0), "말이 없으면 잇지 않는다");
    a.say(b.key, "안녕");
    let ev = a.events();
    assert!(
        matches!(&ev[..], [ChatEvent::Message { friend, message }, ChatEvent::Counts { waiting: 1, unread: 0, .. }]
            if *friend == b.key && message.pending && message.text == "안녕"),
        "{ev:?}"
    );
    assert!(a.plan().offerer && a.plan().friend == b.key);
    join(&mut a, &mut b);
    assert!(!b.plan().offerer);
    carry(&mut a, &mut b);
    let ev = b.events();
    assert!(
        matches!(&ev[..], [ChatEvent::Message { friend, message }, ChatEvent::Counts { unread: 1, waiting: 0, .. }]
            if *friend == a.key && !message.mine && message.text == "안녕"),
        "{ev:?}"
    );
    let delivered = ChatEvent::Delivered {
        friend: b.key,
        upto: 1,
    };
    let ev = a.events();
    assert_eq!(ev[0], delivered);
    assert!(matches!(ev[1], ChatEvent::Counts { waiting: 0, .. }));
    // 이어진 뒤로는 양쪽 다 바로 보낸다
    b.say(a.key, "응");
    carry(&mut a, &mut b);
    a.say(b.key, "뭐 해");
    carry(&mut a, &mut b);
    assert_eq!((a.dialed(), b.dialed()), (1, 1));
    let (ak, bk) = (a.key, b.key);
    assert_eq!(
        a.read(bk),
        [mine("안녕", false), theirs("응"), mine("뭐 해", false)]
    );
    assert_eq!(
        b.read(ak),
        [theirs("안녕"), mine("응", false), theirs("뭐 해")]
    );
}

#[test]
fn both_starting_at_once_end_up_on_one_link() {
    let (mut a, mut b) = pair();
    if a.key > b.key {
        std::mem::swap(&mut a, &mut b);
    }
    a.say(b.key, "내가 먼저");
    b.say(a.key, "아니 내가");
    let (ra, rb) = (a.knocks().remove(0), b.knocks().remove(0));
    a.put(Input::Knock {
        from: b.key,
        room: rb,
    });
    b.put(Input::Knock {
        from: a.key,
        room: ra.clone(),
    });
    assert_eq!((a.dialed(), b.dialed()), (1, 2));
    assert_eq!((a.plan().room, b.plan().room), (ra.clone(), ra));
    let (x, y) = (a.plan().id, b.plan().id);
    a.link(x, LinkEvent::Open);
    b.link(y, LinkEvent::Open);
    carry(&mut a, &mut b);
    let (ak, bk) = (a.key, b.key);
    assert_eq!(a.texts(bk).len(), 2);
    assert_eq!(b.texts(ak).len(), 2);
    assert!(a.read(bk).iter().chain(&b.read(ak)).all(|m| !m.2));
}

// ── 7. 꺼져 있으면 기다리기 ──

#[test]
fn messages_wait_until_the_friend_is_on_and_survive_a_restart() {
    let (mut a, mut b) = pair();
    a.friends(&[(b.key, false)]);
    for t in ["하나", "둘", "셋"] {
        a.say(b.key, t);
    }
    a.wait(3600 * T);
    assert_eq!(a.dialed(), 0, "꺼진 친구에게는 잇지 않는다");
    assert!(
        a.talks.as_ref().unwrap().deadline().is_none(),
        "할 일도 없다"
    );
    let bk = b.key;
    assert!(a.read(bk).iter().all(|m| m.2));
    a.start();
    a.friends(&[(bk, false)]);
    let ev = a.events();
    assert!(
        matches!(ev[..], [ChatEvent::Counts { waiting: 3, .. }]),
        "{ev:?}"
    );
    a.friends(&[(bk, true)]);
    join(&mut a, &mut b);
    carry(&mut a, &mut b);
    let ak = a.key;
    assert_eq!(b.read(ak), [theirs("하나"), theirs("둘"), theirs("셋")]);
    assert!(a.read(bk).iter().all(|m| !m.2));
}

// ── 8. 끊겨도 빠지거나 겹치지 않기 ──

#[test]
fn nothing_is_lost_or_doubled_when_the_link_breaks_anywhere() {
    // 말 다섯 개와 답이 오가는 동안, 몇 번째에서 끊기든 결과가 같아야 한다.
    for cut in 0..12 {
        let (mut a, mut b) = pair();
        for i in 0..5 {
            a.say(b.key, &format!("{i}"));
        }
        join(&mut a, &mut b);
        let (ida, idb) = (a.plan().id, b.plan().id);
        let mut left = cut;
        'broken: loop {
            let (x, y) = (a.sent(), b.sent());
            if x.is_empty() && y.is_empty() {
                break;
            }
            for (to_b, f) in x
                .into_iter()
                .map(|f| (true, f))
                .chain(y.into_iter().map(|f| (false, f)))
            {
                if left == 0 {
                    break 'broken;
                }
                left -= 1;
                if to_b {
                    b.frame(idb, f);
                } else {
                    a.frame(ida, f);
                }
            }
        }
        a.link(ida, LinkEvent::Closed("끊김".into()));
        b.link(idb, LinkEvent::Closed("끊김".into()));
        if cut % 2 == 0 {
            // 받는 쪽 앱도 꺼졌다 켜진다
            let ak = a.key;
            b.start();
            b.friends(&[(ak, true)]);
        }
        a.wait(RETRY_MIN);
        if a.dialed() > 1 {
            join(&mut a, &mut b);
            carry(&mut a, &mut b);
        }
        let (ak, bk) = (a.key, b.key);
        assert_eq!(b.texts(ak), ["0", "1", "2", "3", "4"], "{cut}에서 끊김");
        assert!(a.read(bk).iter().all(|m| !m.2), "{cut}에서 끊김");
    }
}

#[test]
fn news_of_a_link_already_dropped_is_ignored() {
    let (mut a, mut b) = pair();
    a.say(b.key, "하나");
    join(&mut a, &mut b);
    let old = b.plan().id;
    b.link(old, LinkEvent::Closed("끊김".into()));
    a.wait(ANSWER_TIMEOUT);
    join(&mut a, &mut b);
    assert_ne!(b.plan().id, old, "새 연결은 번호가 다르다");
    let say = Frame::Say {
        stream: "s".into(),
        seq: 9,
        at_ms: 1,
        text: "늦은 말".into(),
    };
    b.frame(old, say);
    let ak = a.key;
    assert!(b.texts(ak).is_empty());
}

#[test]
fn a_silent_link_is_replaced() {
    let (mut a, mut b) = pair();
    a.say(b.key, "들려?");
    join(&mut a, &mut b);
    assert_eq!(a.sent().len(), 1);
    a.wait(ANSWER_TIMEOUT - T);
    assert!(a.holds_link());
    a.wait(ANSWER_TIMEOUT);
    assert_eq!(a.dialed(), 2, "답이 없으면 새로 잇는다");
    // 친구는 옛 연결이 살아 있는 줄 알아도 새로 두드리면 옮겨 온다
    join(&mut a, &mut b);
    assert_eq!(b.dialed(), 2);
    carry(&mut a, &mut b);
    let ak = a.key;
    assert_eq!(b.texts(ak), ["들려?"]);
}

#[test]
fn a_link_that_goes_silent_halfway_is_replaced_too() {
    let (mut a, mut b) = pair();
    a.say(b.key, "하나");
    a.say(b.key, "둘");
    join(&mut a, &mut b);
    let Some(Frame::Say { stream, .. }) = a.sent().pop() else {
        panic!("말이 안 감");
    };
    a.wait(T * 5);
    let id = a.plan().id;
    a.frame(id, Frame::Got { stream, seq: 1 });
    a.wait(ANSWER_TIMEOUT - T);
    assert!(
        a.holds_link() && a.dialed() == 1,
        "답이 온 때부터 다시 센다"
    );
    a.wait(T);
    assert_eq!(a.dialed(), 2, "둘째 말의 답이 끝내 안 왔다");
}

#[test]
fn a_message_that_cannot_be_stored_is_not_answered() {
    let (mut a, mut b) = pair();
    a.say(b.key, "하나");
    join(&mut a, &mut b);
    let bad = Frame::Say {
        stream: String::new(),
        seq: 1,
        at_ms: 1,
        text: "번호가 틀린 말".into(),
    };
    let id = b.plan().id;
    b.frame(id, bad);
    assert!(b.sent().is_empty() && !b.holds_link(), "답하지 않고 끊는다");
    let ak = a.key;
    assert!(b.texts(ak).is_empty());
}

#[test]
fn a_long_queue_goes_out_in_order_without_flooding() {
    let (mut a, mut b) = pair();
    a.friends(&[(b.key, false)]);
    let texts: Vec<String> = (0..WINDOW * 3 + 5).map(|i| i.to_string()).collect();
    for t in &texts {
        a.say(b.key, t);
    }
    a.friends(&[(b.key, true)]);
    join(&mut a, &mut b);
    let first = a.sent();
    assert_eq!(first.len(), WINDOW);
    let id = b.plan().id;
    let batch = first
        .iter()
        .map(|f| (id, LinkEvent::Frame(f.encode())))
        .collect();
    let now = b.now;
    b.talks.as_mut().unwrap().on_links(batch, now);
    let answers = b.sent();
    assert_eq!(answers.len(), 1, "한꺼번에 받으면 답은 한 번");
    let id = a.plan().id;
    answers.into_iter().for_each(|f| a.frame(id, f));
    carry(&mut a, &mut b);
    let ak = a.key;
    assert_eq!(b.texts(ak), texts);
}

#[test]
fn an_answer_about_other_numbers_is_not_believed() {
    let (mut a, mut b) = pair();
    a.say(b.key, "하나");
    join(&mut a, &mut b);
    let id = a.plan().id;
    let got = Frame::Got {
        stream: "다른 기록".into(),
        seq: 1,
    };
    a.frame(id, got);
    a.link(id, LinkEvent::Frame(b"???".to_vec()));
    a.frame(id, Frame::Unknown);
    let bk = b.key;
    assert_eq!(a.read(bk), [mine("하나", true)]);
}

// ── 다시 잇기 ──

#[test]
fn knocking_is_repeated_until_the_link_opens() {
    let (mut a, mut b) = pair();
    a.say(b.key, "하나");
    a.wait(KNOCK_EVERY * 2);
    let rooms = a.knocks();
    assert_eq!(rooms.len(), 3);
    assert!(rooms
        .iter()
        .all(|r| *r == rooms[0] && is_valid_room_name(r)));
    for room in rooms {
        b.put(Input::Knock { from: a.key, room });
        b.wait(T);
    }
    assert_eq!(b.dialed(), 1, "같은 방이면 한 번만 잇는다");
    let id = a.plan().id;
    a.link(id, LinkEvent::Open);
    a.wait(KNOCK_EVERY);
    assert!(a.knocks().is_empty());
}

#[test]
fn a_link_that_never_opens_is_tried_less_and_less_often() {
    let (mut a, b) = pair();
    a.say(b.key, "하나");
    let mut gaps = vec![];
    for _ in 0..10 {
        let (n, id) = (a.dialed(), a.plan().id);
        a.link(id, LinkEvent::Closed("안 됨".into()));
        let start = a.now;
        while a.dialed() == n {
            a.wait(T);
        }
        gaps.push(a.now - start);
    }
    assert!(gaps.windows(2).all(|w| w[0] <= w[1]), "{gaps:?}");
    assert_eq!((gaps[0], gaps[9]), (RETRY_MIN, RETRY_MAX));
    let (n, id) = (a.dialed(), a.plan().id);
    a.link(id, LinkEvent::Closed("안 됨".into()));
    // 다른 친구의 소식이 와도 쉬는 시간은 그대로다
    let other = Side::new().key;
    a.friends(&[(b.key, true), (other, true)]);
    assert_eq!(a.dialed(), n);
    // 친구가 껐다 켜면 처음부터 다시 바로 해 본다
    a.friends(&[(b.key, false)]);
    a.friends(&[(b.key, true)]);
    assert_eq!(a.dialed(), n + 1);
}

#[test]
fn a_new_message_does_not_wait_out_the_pause() {
    let (mut a, b) = pair();
    a.say(b.key, "하나");
    let id = a.plan().id;
    a.link(id, LinkEvent::Closed("안 됨".into()));
    a.say(b.key, "둘");
    assert_eq!(a.dialed(), 2);
}

#[test]
fn a_friend_cannot_make_us_reconnect_all_the_time() {
    let (mut a, b) = pair();
    for i in 0..100 {
        a.put(Input::Knock {
            from: b.key,
            room: format!("chat-{i}"),
        });
    }
    assert_eq!(a.dialed(), 1);
    a.wait(KNOCK_GAP);
    a.put(Input::Knock {
        from: b.key,
        room: "이상한 방 이름".into(),
    });
    assert_eq!(a.dialed(), 1);
    a.put(Input::Knock {
        from: b.key,
        room: "chat-new".into(),
    });
    assert_eq!(a.dialed(), 2, "뜸하게 두드리면 받아 준다");
}

// ── 10. 친구만 ──

#[test]
fn strangers_and_removed_friends_are_ignored() {
    let (mut a, mut b) = pair();
    let stranger = Side::new().key;
    a.put(Input::Knock {
        from: stranger,
        room: "chat-1".into(),
    });
    a.say(stranger, "누구세요");
    a.put(Input::Seen { friend: stranger });
    a.put(Input::Clear { friend: stranger });
    assert_eq!(a.dialed(), 0);
    assert!(a.events().is_empty());
    b.say(a.key, "하나");
    join(&mut b, &mut a);
    // 이어진 채로 친구를 지우거나 차단한다
    a.friends(&[]);
    assert!(!a.holds_link());
    let id = a.plan().id;
    for f in b.sent() {
        a.frame(id, f);
    }
    a.friends(&[(b.key, true)]);
    let bk = b.key;
    assert!(a.texts(bk).is_empty());
}

// ── 13. 필요할 때만 잇기 ──

#[test]
fn a_quiet_link_is_closed_and_opened_again_when_needed() {
    let (mut a, mut b) = pair();
    a.say(b.key, "하나");
    join(&mut a, &mut b);
    carry(&mut a, &mut b);
    a.wait(IDLE - T);
    assert!(a.holds_link());
    a.say(b.key, "둘");
    carry(&mut a, &mut b);
    a.wait(IDLE - T);
    assert!(a.holds_link(), "말이 오가면 더 열어 둔다");
    a.wait(T);
    assert!(!a.holds_link());
    assert!(a.talks.as_ref().unwrap().deadline().is_none());
    let id = b.plan().id;
    b.link(id, LinkEvent::Closed("연결을 닫음".into()));
    b.wait(600 * T);
    assert_eq!(
        (a.dialed(), b.dialed()),
        (1, 1),
        "보낼 말이 없으면 그대로 둔다"
    );
    b.say(a.key, "셋");
    join(&mut b, &mut a);
    carry(&mut b, &mut a);
    let bk = b.key;
    assert_eq!(a.texts(bk), ["하나", "둘", "셋"]);
}

#[test]
fn an_open_link_outlives_the_server() {
    let (mut a, mut b) = pair();
    a.say(b.key, "하나");
    join(&mut a, &mut b);
    carry(&mut a, &mut b);
    // 서버가 꺼지면 친구가 꺼진 것처럼 보이지만, 이어진 길은 그대로다
    a.friends(&[(b.key, false)]);
    a.say(b.key, "둘");
    carry(&mut a, &mut b);
    let ak = a.key;
    assert_eq!(b.texts(ak), ["하나", "둘"]);
}

// ── 읽기, 지우기 ──

#[test]
fn counts_follow_reading_and_clearing() {
    let (mut a, mut b) = pair();
    a.say(b.key, "하나");
    a.say(b.key, "둘");
    join(&mut a, &mut b);
    carry(&mut a, &mut b);
    b.events();
    b.put(Input::Seen { friend: a.key });
    let counts = |unread, waiting| ChatEvent::Counts {
        friend: a.key,
        unread,
        waiting,
    };
    assert_eq!(b.events(), [counts(0, 0)]);
    b.put(Input::Seen { friend: a.key });
    assert!(b.events().is_empty(), "바뀐 것이 없으면 알리지 않는다");
    b.put(Input::Clear { friend: a.key });
    assert_eq!(b.events(), [ChatEvent::Cleared { friend: a.key }]);
    let ak = a.key;
    assert!(b.texts(ak).is_empty());
}

#[test]
fn clearing_drops_messages_that_were_waiting() {
    let (mut a, mut b) = pair();
    a.friends(&[(b.key, false)]);
    a.say(b.key, "지울 말");
    a.put(Input::Clear { friend: b.key });
    a.friends(&[(b.key, true)]);
    assert_eq!(a.dialed(), 0);
    a.say(b.key, "새 말");
    join(&mut a, &mut b);
    carry(&mut a, &mut b);
    let ak = a.key;
    assert_eq!(b.texts(ak), ["새 말"]);
}

#[test]
fn older_messages_are_read_on_request() {
    let (mut a, b) = pair();
    for i in 0..5 {
        a.say(b.key, &i.to_string());
    }
    a.events();
    a.put(Input::Open {
        friend: b.key,
        limit: 2,
    });
    let ev = a.events();
    let [ChatEvent::Page {
        page, older: false, ..
    }] = &ev[..]
    else {
        panic!("{ev:?}")
    };
    assert_eq!(page.messages[0].text, "3");
    let before = page.earlier.unwrap();
    a.put(Input::Older {
        friend: b.key,
        before,
        limit: 10,
    });
    let ev = a.events();
    let [ChatEvent::Page {
        page, older: true, ..
    }] = &ev[..]
    else {
        panic!("{ev:?}")
    };
    assert_eq!((page.messages.len(), page.earlier), (3, None));
}

#[test]
fn a_message_that_cannot_be_kept_is_refused_out_loud() {
    let (mut a, b) = pair();
    a.say(b.key, &"가".repeat(5000));
    assert!(a.notices()[0].contains("너무 길어요"));
    assert_eq!(a.dialed(), 0);
}

#[test]
fn a_clock_that_runs_ahead_does_not_put_messages_in_the_future() {
    let (mut a, b) = pair();
    a.put(Input::Knock {
        from: b.key,
        room: "chat-1".into(),
    });
    let id = a.plan().id;
    a.link(id, LinkEvent::Open);
    a.events();
    for (seq, at_ms) in [(1, 5), (2, u64::MAX)] {
        a.frame(
            id,
            Frame::Say {
                stream: "s".into(),
                seq,
                at_ms,
                text: "말".into(),
            },
        );
    }
    let times: Vec<u64> = a
        .events()
        .into_iter()
        .filter_map(|e| match e {
            ChatEvent::Message { message, .. } => Some(message.at_ms),
            _ => None,
        })
        .collect();
    assert_eq!(times[0], 5);
    assert!(times[1] <= now_ms());
}
