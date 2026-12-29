//! 언제 친구와 잇고, 무엇을 다시 보내고, 무엇을 받았다고 답할지 정한다.
//!
//! 로비가 친구 목록과 접속 상태, 친구가 두드린 소식([`Input::Knock`])을 알려 주고, 여기서는 두드려
//! 달라는 말([`Output::Knock`])을 돌려준다. 대화 내용은 로비와 서버로 가지 않고 [`super::link`]로만 간다.
//!
//! 시간과 연결을 밖에서 넣어 주므로 시험에서 손으로 돌릴 수 있다.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use jojal_protocol::{is_valid_room_name, Identity, PublicKey};
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::frame::Frame;
use super::key::ChatKey;
use super::link::{self, LinkEvent, LinkEvents, Plan};
use super::store::{ChatStore, Conversation};
use super::ChatEvent;
use crate::lobby::LobbyEvent;
use crate::profile::Profile;
use crate::signaling::{now_ms, random_hex};

/// 상대가 방에 들어올 때까지 다시 두드리는 간격.
const KNOCK_EVERY: Duration = Duration::from_secs(3);
/// 보낸 말에 답이 없으면 끊긴 연결로 본다.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// 말이 없으면 연결을 닫는다.
const IDLE: Duration = Duration::from_secs(120);
/// 이어지지 않을 때 다시 시도하기까지의 가장 짧은 시간과 가장 긴 시간.
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(120);
/// 답을 기다리지 않고 한꺼번에 보내는 말의 수.
const WINDOW: usize = 64;
/// 친구가 두드린 것을 받아들이는 가장 짧은 간격.
const KNOCK_GAP: Duration = Duration::from_millis(500);

/// 로비와 앱이 알려 주는 것.
#[derive(Debug)]
pub(crate) enum Input {
    /// 지금 친구 전부와, 말을 보낼 수 있는지 (켜져 있고 이 기능을 아는 앱인지)
    Friends(Vec<(PublicKey, bool)>),
    /// 친구가 이 방에서 이어 달라고 함
    Knock {
        from: PublicKey,
        room: String,
    },
    Say {
        to: PublicKey,
        text: String,
    },
    /// 가장 최근 대화를 읽어 달라
    Open {
        friend: PublicKey,
        limit: usize,
    },
    /// `before`보다 오래된 대화를 읽어 달라
    Older {
        friend: PublicKey,
        before: u64,
        limit: usize,
    },
    /// 여기까지 읽었음
    Seen {
        friend: PublicKey,
    },
    Clear {
        friend: PublicKey,
    },
}

/// 로비에 시키는 것.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Output {
    /// 대화 기록을 열었으니 친구들에게 말을 받을 수 있다고 알려도 된다.
    Ready,
    /// 친구에게 이 방에서 이어 달라고 전해 달라.
    Knock { to: PublicKey, room: String },
}

type Connect = Box<dyn Fn(Plan) -> mpsc::UnboundedSender<Vec<u8>> + Send>;

/// 친구 한 명과 이어진 길.
enum Line {
    None,
    /// 잇는 중
    Dialing {
        plan: Plan,
        out: mpsc::UnboundedSender<Vec<u8>>,
        /// 내가 두드렸으면 다시 두드릴 시각
        knock_at: Option<Instant>,
    },
    Open {
        plan: Plan,
        out: mpsc::UnboundedSender<Vec<u8>>,
        /// 여기까지 보냈다 (답은 아직 못 받았을 수 있음)
        sent: u64,
        /// 말이나 답이 마지막으로 오간 시각
        used: Instant,
        /// 답을 기다리는 말이 있으면, 끊긴 것으로 볼 시각
        answer_by: Option<Instant>,
    },
}

impl Line {
    fn plan(&self) -> Option<&Plan> {
        match self {
            Line::None => None,
            Line::Dialing { plan, .. } | Line::Open { plan, .. } => Some(plan),
        }
    }
}

struct Talk {
    log: Conversation,
    /// 친구가 켜져 있고 이 기능을 아는 앱을 쓰는지
    reachable: bool,
    line: Line,
    /// 연달아 잇지 못한 횟수와, 다시 해 볼 시각
    fails: u32,
    retry_at: Instant,
    /// 친구가 두드린 것을 마지막으로 받아들인 시각
    knocked: Option<Instant>,
    /// 앱에 마지막으로 알린 숫자 (안 읽은 말, 기다리는 말)
    told: (u32, usize),
}

impl Talk {
    fn wants_line(&self) -> bool {
        self.reachable && self.log.waiting() > 0 && matches!(self.line, Line::None)
    }

    /// 다음에 할 일이 있는 시각.
    fn deadline(&self) -> Option<Instant> {
        match &self.line {
            Line::None => self.wants_line().then_some(self.retry_at),
            Line::Dialing { knock_at, .. } => *knock_at,
            Line::Open {
                used, answer_by, ..
            } => Some(answer_by.unwrap_or(*used + IDLE)),
        }
    }

    /// 쉬었다가 다시 잇는다. 이어지지 않을수록 길게 쉰다.
    fn rest(&mut self, now: Instant) {
        self.line = Line::None;
        let wait = RETRY_MIN * 2u32.pow(self.fails.min(10));
        self.retry_at = now + wait.min(RETRY_MAX);
        self.fails += 1;
    }
}

pub(super) struct Talks {
    me: PublicKey,
    store: ChatStore,
    talks: HashMap<PublicKey, Talk>,
    connect: Connect,
    next_link: u64,
    out: mpsc::UnboundedSender<Output>,
    events: mpsc::UnboundedSender<LobbyEvent>,
}

impl Talks {
    fn new(
        me: PublicKey,
        store: ChatStore,
        connect: Connect,
        out: mpsc::UnboundedSender<Output>,
        events: mpsc::UnboundedSender<LobbyEvent>,
    ) -> Self {
        Self {
            me,
            store,
            talks: HashMap::new(),
            connect,
            next_link: 0,
            out,
            events,
        }
    }

    fn emit(&self, ev: ChatEvent) {
        let _ = self.events.send(LobbyEvent::Chat(ev));
    }

    fn notice(&self, e: &anyhow::Error) {
        let _ = self.events.send(LobbyEvent::Notice(format!("{e:#}")));
    }

    fn tell_counts(&mut self, friend: PublicKey) {
        let Some(talk) = self.talks.get_mut(&friend) else {
            return;
        };
        let now = (talk.log.unread(), talk.log.waiting());
        if std::mem::replace(&mut talk.told, now) != now {
            self.emit(ChatEvent::Counts {
                friend,
                unread: now.0,
                waiting: now.1,
            });
        }
    }

    // ── 앱과 로비가 시킨 일 ──

    fn on_input(&mut self, input: Input, now: Instant) {
        match input {
            Input::Friends(list) => self.set_friends(&list, now),
            Input::Knock { from, room } => self.on_knock(from, room, now),
            Input::Say { to, text } => self.say(to, &text, now),
            Input::Open { friend, limit } => self.show(friend, None, limit),
            Input::Older {
                friend,
                before,
                limit,
            } => self.show(friend, Some(before), limit),
            Input::Seen { friend } => {
                if let Some(talk) = self.talks.get_mut(&friend) {
                    if let Err(e) = talk.log.mark_read() {
                        log::warn!("읽었다고 적지 못함: {e:#}");
                    }
                    self.tell_counts(friend);
                }
            }
            Input::Clear { friend } => {
                if let Some(talk) = self.talks.get_mut(&friend) {
                    match talk.log.clear() {
                        Ok(()) => self.emit(ChatEvent::Cleared { friend }),
                        Err(e) => self.notice(&e),
                    }
                    self.tell_counts(friend);
                }
            }
        }
    }

    fn set_friends(&mut self, list: &[(PublicKey, bool)], now: Instant) {
        // 지우거나 차단한 친구와는 바로 끊는다. 지난 대화 파일은 그대로 둔다.
        self.talks.retain(|k, _| list.iter().any(|(f, _)| f == k));
        for (friend, reachable) in list {
            if !self.talks.contains_key(friend) {
                let log = match self.store.conversation(friend) {
                    Ok(log) => log,
                    Err(e) => {
                        log::warn!("{} 와의 대화를 열지 못함: {e:#}", friend.short());
                        continue;
                    }
                };
                let talk = Talk {
                    log,
                    reachable: false,
                    line: Line::None,
                    fails: 0,
                    retry_at: now,
                    knocked: None,
                    told: (0, 0),
                };
                self.talks.insert(*friend, talk);
                self.tell_counts(*friend);
            }
            let talk = self.talks.get_mut(friend).expect("방금 넣음");
            let came_back = *reachable && !talk.reachable;
            talk.reachable = *reachable;
            if came_back {
                talk.fails = 0;
                talk.retry_at = now;
                self.pump(*friend, now);
            }
        }
    }

    fn say(&mut self, to: PublicKey, text: &str, now: Instant) {
        let Some(talk) = self.talks.get_mut(&to) else {
            return;
        };
        match talk.log.write(text, now_ms()) {
            Ok(message) => {
                talk.retry_at = now;
                self.emit(ChatEvent::Message {
                    friend: to,
                    message,
                });
                self.tell_counts(to);
                self.pump(to, now);
            }
            Err(e) => self.notice(&e),
        }
    }

    fn show(&mut self, friend: PublicKey, before: Option<u64>, limit: usize) {
        if let Some(talk) = self.talks.get(&friend) {
            self.emit(ChatEvent::Page {
                friend,
                page: talk.log.read(before, limit),
                older: before.is_some(),
            });
        }
    }

    // ── 잇기 ──

    fn dial(&mut self, friend: PublicKey, room: String, offerer: bool, now: Instant) {
        let Some(talk) = self.talks.get_mut(&friend) else {
            return;
        };
        let plan = Plan {
            id: self.next_link,
            friend,
            room,
            offerer,
        };
        self.next_link += 1;
        // 옛 연결을 먼저 버린다.
        talk.line = Line::None;
        talk.line = Line::Dialing {
            out: (self.connect)(plan.clone()),
            plan,
            knock_at: offerer.then_some(now),
        };
    }

    fn on_knock(&mut self, from: PublicKey, room: String, now: Instant) {
        let Some(talk) = self.talks.get_mut(&from) else {
            return;
        };
        if !is_valid_room_name(&room) || talk.line.plan().is_some_and(|p| p.room == room) {
            return;
        }
        // 서로 동시에 두드렸으면 키가 작은 쪽의 방으로 모인다.
        if matches!(&talk.line, Line::Dialing { plan, .. } if plan.offerer) && self.me < from {
            return;
        }
        if talk.knocked.is_some_and(|at| now < at + KNOCK_GAP) {
            return;
        }
        talk.knocked = Some(now);
        self.dial(from, room, false, now);
    }

    /// 보낼 것이 있으면 보내고, 길이 없으면 잇는다.
    fn pump(&mut self, friend: PublicKey, now: Instant) {
        let Some(talk) = self.talks.get_mut(&friend) else {
            return;
        };
        if talk.wants_line() && now >= talk.retry_at {
            match random_hex() {
                Ok(id) => self.dial(friend, format!("chat-{id}"), true, now),
                Err(e) => return log::warn!("{e:#}"),
            }
            return self.keep_knocking(friend, now);
        }
        let Line::Open {
            out,
            sent,
            used,
            answer_by,
            ..
        } = &mut talk.line
        else {
            return;
        };
        let flying = talk.log.waiting() - talk.log.pending(*sent, usize::MAX).len();
        for m in talk.log.pending(*sent, WINDOW.saturating_sub(flying)) {
            let say = Frame::Say {
                stream: talk.log.stream().to_owned(),
                seq: m.seq,
                at_ms: m.at_ms,
                text: m.text,
            };
            // 연결이 이미 끝났으면 곧 닫혔다는 소식이 온다.
            let _ = out.send(say.encode());
            *sent = m.seq;
            *used = now;
            answer_by.get_or_insert(now + ANSWER_TIMEOUT);
        }
    }

    fn keep_knocking(&mut self, friend: PublicKey, now: Instant) {
        let Some(Line::Dialing {
            plan,
            knock_at: Some(at),
            ..
        }) = self.talks.get_mut(&friend).map(|t| &mut t.line)
        else {
            return;
        };
        if now >= *at {
            *at = now + KNOCK_EVERY;
            let _ = self.out.send(Output::Knock {
                to: friend,
                room: plan.room.clone(),
            });
        }
    }

    // ── 연결에서 온 소식 ──

    /// 한꺼번에 온 소식을 처리한다. 받은 말은 모두 디스크에 남긴 다음에 한 번만 답한다.
    fn on_links(&mut self, events: Vec<(u64, LinkEvent)>, now: Instant) {
        let mut received: Vec<(PublicKey, Vec<super::Message>)> = vec![];
        for (id, ev) in events {
            let Some(friend) = self
                .talks
                .iter()
                .find(|(_, t)| t.line.plan().is_some_and(|p| p.id == id))
                .map(|(k, _)| *k)
            else {
                continue;
            };
            match ev {
                LinkEvent::Open => self.on_open(friend, now),
                LinkEvent::Closed(reason) => {
                    log::info!("{} 와의 대화 연결이 끝남: {reason}", friend.short());
                    if let Some(talk) = self.talks.get_mut(&friend) {
                        talk.rest(now);
                    }
                }
                LinkEvent::Frame(bytes) => match Frame::decode(&bytes) {
                    Some(Frame::Say {
                        stream,
                        seq,
                        at_ms,
                        text,
                    }) => {
                        if !received.iter().any(|(k, _)| *k == friend) {
                            received.push((friend, vec![]));
                        }
                        // 친구 시계가 빨라도 앞날의 말이 되지는 않게 한다.
                        let at_ms = at_ms.min(now_ms());
                        match self.keep(friend, &stream, seq, at_ms, &text) {
                            Ok(message) => {
                                let list = received.iter_mut().find(|(k, _)| *k == friend);
                                list.expect("방금 넣음").1.extend(message);
                            }
                            Err(e) => {
                                log::warn!("{} 의 말을 받지 못함: {e:#}", friend.short());
                                self.hang_up(friend, now);
                            }
                        }
                    }
                    Some(Frame::Got { stream, seq }) => self.on_got(friend, &stream, seq, now),
                    Some(Frame::Unknown) => {}
                    None => log::warn!("{} 가 보낸 것을 읽을 수 없음", friend.short()),
                },
            }
        }
        for (friend, messages) in received {
            self.answer(friend, messages, now);
        }
    }

    fn on_open(&mut self, friend: PublicKey, now: Instant) {
        let Some(talk) = self.talks.get_mut(&friend) else {
            return;
        };
        match std::mem::replace(&mut talk.line, Line::None) {
            Line::Dialing { plan, out, .. } => {
                talk.line = Line::Open {
                    plan,
                    out,
                    sent: 0,
                    used: now,
                    answer_by: None,
                };
                self.pump(friend, now);
            }
            other => talk.line = other,
        }
    }

    fn keep(
        &mut self,
        friend: PublicKey,
        stream: &str,
        seq: u64,
        at_ms: u64,
        text: &str,
    ) -> Result<Option<super::Message>> {
        match self.talks.get_mut(&friend) {
            Some(talk) => talk.log.receive(stream, seq, at_ms, text),
            None => Ok(None),
        }
    }

    /// 받은 말을 디스크에 내린 다음 받았다고 답하고 앱에 알린다.
    fn answer(&mut self, friend: PublicKey, messages: Vec<super::Message>, now: Instant) {
        let Some(talk) = self.talks.get_mut(&friend) else {
            return;
        };
        if let Err(e) = talk.log.flush() {
            // 답하지 않으면 친구가 다시 보낸다.
            self.notice(&e);
            return self.hang_up(friend, now);
        }
        if let Line::Open { out, used, .. } = &mut talk.line {
            let (stream, seq) = talk.log.received();
            let got = Frame::Got {
                stream: stream.to_owned(),
                seq,
            };
            let _ = out.send(got.encode());
            *used = now;
        }
        for message in messages {
            self.emit(ChatEvent::Message { friend, message });
        }
        self.tell_counts(friend);
    }

    fn on_got(&mut self, friend: PublicKey, stream: &str, seq: u64, now: Instant) {
        let Some(talk) = self.talks.get_mut(&friend) else {
            return;
        };
        if stream != talk.log.stream() {
            return;
        }
        match talk.log.delivered(seq) {
            Ok(false) => return,
            Ok(true) => {}
            // 적지 못하면 다음에 한 번 더 보내고, 친구 쪽이 겹치는 것을 버린다.
            Err(e) => log::warn!("전달된 것을 적지 못함: {e:#}"),
        }
        talk.fails = 0;
        let waiting = talk.log.waiting();
        if let Line::Open {
            used, answer_by, ..
        } = &mut talk.line
        {
            *used = now;
            *answer_by = (waiting > 0).then_some(now + ANSWER_TIMEOUT);
        }
        self.emit(ChatEvent::Delivered { friend, upto: seq });
        self.tell_counts(friend);
        self.pump(friend, now);
    }

    /// 연결을 버리고 쉬었다가 다시 잇는다.
    fn hang_up(&mut self, friend: PublicKey, now: Instant) {
        if let Some(talk) = self.talks.get_mut(&friend) {
            talk.rest(now);
        }
    }

    // ── 시간이 지나면 하는 일 ──

    /// 다음에 [`Self::on_time`]을 불러야 하는 시각. 할 일이 없으면 `None`.
    fn deadline(&self) -> Option<Instant> {
        self.talks.values().filter_map(Talk::deadline).min()
    }

    fn on_time(&mut self, now: Instant) {
        let due: Vec<PublicKey> = self
            .talks
            .iter()
            .filter(|(_, t)| t.deadline().is_some_and(|at| at <= now))
            .map(|(k, _)| *k)
            .collect();
        for friend in due {
            let talk = self.talks.get_mut(&friend).expect("방금 찾음");
            match &talk.line {
                Line::None => self.pump(friend, now),
                Line::Dialing { .. } => self.keep_knocking(friend, now),
                Line::Open {
                    answer_by: None, ..
                } => talk.line = Line::None,
                Line::Open { .. } => {
                    log::info!("{} 가 답하지 않아 다시 이음", friend.short());
                    talk.retry_at = now;
                    talk.line = Line::None;
                    self.pump(friend, now);
                }
            }
        }
    }
}

/// 대화를 맡는 일꾼을 시작한다. 입구를 버리면 끝난다.
pub(crate) fn start(
    identity: Arc<Identity>,
    profile: Profile,
    server: String,
    events: mpsc::UnboundedSender<LobbyEvent>,
) -> (
    mpsc::UnboundedSender<Input>,
    mpsc::UnboundedReceiver<Output>,
) {
    let (in_tx, input) = mpsc::unbounded_channel();
    let (out, out_rx) = mpsc::unbounded_channel();
    tokio::spawn(run(identity, profile, server, input, out, events));
    (in_tx, out_rx)
}

async fn run(
    identity: Arc<Identity>,
    profile: Profile,
    server: String,
    mut input: mpsc::UnboundedReceiver<Input>,
    out: mpsc::UnboundedSender<Output>,
    events: mpsc::UnboundedSender<LobbyEvent>,
) {
    let me = identity.public_key();
    let opened = tokio::task::spawn_blocking(move || {
        let key = ChatKey::load_or_create(&profile, &me)?;
        ChatStore::open(profile.dir(), &key)
    });
    let store = match opened.await.unwrap_or_else(|e| Err(e.into())) {
        Ok(store) => store,
        Err(e) => {
            // 전화와 친구 요청은 그대로 된다. 친구가 보내는 말은 친구 쪽에서 기다린다.
            log::warn!("대화 기록을 열지 못함: {e:#}");
            while let Some(i) = input.recv().await {
                if matches!(i, Input::Say { .. } | Input::Open { .. }) {
                    let text = format!("대화를 열지 못했어요: {e:#}");
                    let _ = events.send(LobbyEvent::Notice(text));
                }
            }
            return;
        }
    };
    if let Some(dir) = store.set_aside() {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        let text = format!(
            "지난 대화를 여는 열쇠가 없어져서 새로 시작해요. 옛 파일은 지우지 않고 앱 폴더의 {name} 에 두었어요"
        );
        let _ = events.send(LobbyEvent::Notice(text));
    }
    let (link_tx, mut links): (LinkEvents, _) = mpsc::unbounded_channel();
    let connect = move |plan| link::open(identity.clone(), server.clone(), plan, link_tx.clone());
    let _ = out.send(Output::Ready);
    let mut talks = Talks::new(me, store, Box::new(connect), out, events);
    loop {
        let deadline = talks.deadline();
        tokio::select! {
            i = input.recv() => match i {
                Some(i) => talks.on_input(i, Instant::now()),
                None => return,
            },
            Some(first) = links.recv() => {
                let mut batch = vec![first];
                while batch.len() < WINDOW {
                    match links.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }
                talks.on_links(batch, Instant::now());
            }
            () = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                talks.on_time(Instant::now());
            }
        }
    }
}

#[cfg(test)]
#[path = "talks_tests.rs"]
mod tests;
