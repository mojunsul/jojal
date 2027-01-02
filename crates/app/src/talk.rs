//! 통화 밖에서 친구와 나누는 대화 화면 (이슈 #195).
//!
//! 저장하고 보내는 일은 `jojal_core::chat`이 한다. 여기서는 지금 열어 둔 대화 하나의 말들을 화면
//! 모양으로 바꾸고, 안 읽은 수와 알림을 맡는다. 모두 UI 스레드에서 돈다.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike, Weekday};
use jojal_core::chat::{check_text, ChatEvent, Message, Page};
use jojal_core::lobby::{LobbyHandle, LobbyState};
use jojal_core::PublicKey;
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, VecModel, Weak};

use crate::call::bird_of;
use crate::{full_view, notify, AppWindow, ChatLine};

/// 한 번에 읽는 말의 수.
const PAGE: usize = 60;
/// 화면에 올려 두는 말의 수. 위로 더 올라가면 아래쪽 말을 내린다.
const MOST: usize = 10 * PAGE;
/// 켜져 있는 친구에게는 금방 가므로, 이만큼 지나도 못 갔을 때만 "대기 중"을 보인다.
const PATIENCE: Duration = Duration::from_secs(3);
/// 같은 친구의 새 말을 알리는 가장 짧은 간격.
const TELL_EVERY: Duration = Duration::from_secs(5);
/// 이만큼 쉬었다가 쓴 말은 이름과 시각을 다시 보인다.
const NEW_GROUP_MS: u64 = 5 * 60 * 1000;

#[derive(Debug, Clone)]
struct Friend {
    name: String,
    key: PublicKey,
    online: bool,
    /// 친구의 앱이 통화 밖의 대화를 아는지
    chat: bool,
}

/// 열어 둔 대화.
struct Open {
    key: PublicKey,
    messages: Vec<Message>,
    /// `messages`와 같은 순서로, 화면에 보이는 줄
    lines: Rc<VecModel<ChatLine>>,
    /// 첫 토막을 읽었는지
    loaded: bool,
    /// 더 오래된 말을 읽을 자리
    earlier: Option<u64>,
    /// 오래된 말을 달라고 해 두었는지
    asked: bool,
    /// 아래쪽 말을 내려서, 새 말을 이어 붙일 수 없는지
    cut: bool,
}

#[derive(Default)]
struct Talks {
    lobby: Option<LobbyHandle>,
    friends: Vec<Friend>,
    unread: HashMap<PublicKey, u32>,
    open: Option<Open>,
    /// 둘이 통화하는 친구. 이 친구와의 대화가 통화 채팅을 대신한다.
    in_call: Option<PublicKey>,
    /// 친구마다 쓰다 만 글. 앱을 끄면 사라진다.
    drafts: HashMap<PublicKey, SharedString>,
    /// 마지막으로 알림을 띄운 때
    told: HashMap<PublicKey, Instant>,
    /// 창에 포커스가 있는지
    looking: bool,
}

thread_local! {
    static TALKS: RefCell<Talks> = RefCell::default();
}

impl Talks {
    fn friend(&self, key: &PublicKey) -> Option<&Friend> {
        self.friends.iter().find(|f| f.key == *key)
    }

    fn open_with(&mut self, key: &PublicKey) -> Option<&mut Open> {
        self.open.as_mut().filter(|o| o.key == *key)
    }

    /// 닫거나 다른 대화로 가기 전에 쓰던 글을 둔다. 다른 친구에게 잘못 보내지 않게 하려는 것이다.
    fn keep_draft(&mut self, w: &AppWindow) {
        if let Some(o) = &self.open {
            self.drafts.insert(o.key, w.get_talk_draft());
        }
    }

    /// 이 친구와의 대화를 지금 눈으로 보고 있는지. 통화 중에 채팅을 접었으면 안 보인다.
    fn sees(&self, w: &AppWindow, key: &PublicKey) -> bool {
        self.looking
            && self.open.as_ref().is_some_and(|o| o.key == *key)
            && (!w.get_busy() || w.get_chat_open())
    }
}

/// 말 옆에 보일 이름과 새.
#[derive(Debug, Clone, Default)]
struct Who {
    friend: SharedString,
    bird: i32,
    me: SharedString,
}

impl Who {
    fn new(w: &AppWindow, friend: &str) -> Self {
        Self {
            friend: friend.into(),
            bird: bird_of(w, friend).unwrap_or(1),
            me: w.get_my_nickname(),
        }
    }

    /// 이 말을 한 사람의 이름과 새. 내 새는 0번이다.
    fn says(&self, m: &Message) -> (&SharedString, i32) {
        if m.mine {
            (&self.me, 0)
        } else {
            (&self.friend, self.bird)
        }
    }
}

/// 안 읽은 말의 수 (친구 목록을 그릴 때 쓴다).
pub fn unread(friend: &PublicKey) -> i32 {
    let count = TALKS.with_borrow(|t| t.unread.get(friend).copied().unwrap_or(0));
    i32::try_from(count).unwrap_or(i32::MAX)
}

pub fn wire(window: &AppWindow, lobby: LobbyHandle) {
    TALKS.set(Talks {
        lobby: Some(lobby),
        ..Talks::default()
    });
    let on = |f: fn(&AppWindow)| {
        let weak = window.as_weak();
        move || {
            if let Some(w) = weak.upgrade() {
                f(&w);
            }
        }
    };
    let weak = window.as_weak();
    window.on_open_talk(move |name| {
        if let Some(w) = weak.upgrade() {
            open(&w, &name);
        }
    });
    let weak = window.as_weak();
    window.on_send_talk(move |text| weak.upgrade().is_some_and(|w| send(&w, &text)));
    window.on_close_talk(on(close));
    window.on_older_talk(on(older));
    window.on_latest_talk(on(latest));
    window.on_clear_talk(on(clear));
    window.on_talk_seen(on(seen));
    let weak = window.as_weak();
    window.window().on_winit_window_event(move |_, event| {
        if let (WindowEvent::Focused(focused), Some(w)) = (event, weak.upgrade()) {
            look(&w, *focused);
            full_view::focus_changed(&w);
            crate::camera::focus_changed(&w, *focused);
        }
        EventResult::Propagate
    });
}

// ── 단추 ──

/// 친구와의 대화를 연다. 새나 목록의 줄을 눌렀을 때 온다.
pub fn open(w: &AppWindow, name: &str) {
    let key = TALKS.with_borrow_mut(|t| {
        let key = t.friends.iter().find(|f| f.name == name)?.key;
        if t.open.as_ref().is_some_and(|o| o.key == key) {
            return None;
        }
        t.keep_draft(w);
        t.open = Some(Open {
            key,
            messages: vec![],
            lines: Rc::default(),
            loaded: false,
            earlier: None,
            asked: false,
            cut: false,
        });
        Some(key)
    });
    let Some(key) = key else { return };
    let draft = TALKS.with_borrow_mut(|t| t.drafts.remove(&key));
    w.set_talk_draft(draft.unwrap_or_default());
    w.set_talk(ModelRc::default());
    // 다 읽기 전에는 "나눈 말이 없다"고 하지 않는다.
    w.set_talk_more(true);
    w.set_talk_cut(false);
    w.set_talk_news(false);
    w.set_talking(name.into());
    refresh(w);
    latest(w);
}

/// 닫는다. 통화하면서 다른 친구의 대화를 보던 중이면 통화하는 친구의 대화로 돌아간다.
fn close(w: &AppWindow) {
    let was = TALKS.with_borrow(|t| t.open.as_ref().map(|o| o.key));
    shut(w);
    if was != TALKS.with_borrow(|t| t.in_call) {
        open_call_chat(w);
    }
}

fn shut(w: &AppWindow) {
    TALKS.with_borrow_mut(|t| {
        t.keep_draft(w);
        t.open = None;
    });
    w.set_talking(SharedString::default());
    w.set_talk(ModelRc::default());
}

/// 보냈으면 `true`. 보낸 말은 저장된 뒤에 [`ChatEvent::Message`]로 돌아와 화면에 보인다.
fn send(w: &AppWindow, text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    if let Err(e) = check_text(text) {
        w.set_talk_hint(e.to_string().into());
        return false;
    }
    let sent = TALKS.with_borrow(|t| {
        let (Some(o), Some(lobby)) = (&t.open, &t.lobby) else {
            return false;
        };
        // 기록을 열지 못했으면 쓴 말이 갈 곳이 없다.
        if o.loaded {
            lobby.send_chat(o.key, text);
        }
        o.loaded
    });
    if !sent {
        // 다시 열어 본다. 못 열면 까닭이 안내로 뜬다.
        latest(w);
    }
    sent
}

fn older(_: &AppWindow) {
    TALKS.with_borrow_mut(|t| {
        let (Some(o), Some(lobby)) = (&mut t.open, &t.lobby) else {
            return;
        };
        if let (Some(before), false) = (o.earlier, o.asked) {
            o.asked = true;
            lobby.older_chat(o.key, before, PAGE);
        }
    });
}

/// 맨 아래로 간다. 아래쪽 말을 내려 두었으면 최근 말을 다시 읽는다.
fn latest(w: &AppWindow) {
    let whole = TALKS.with_borrow(|t| {
        let (Some(o), Some(lobby)) = (&t.open, &t.lobby) else {
            return true;
        };
        let whole = o.loaded && !o.cut;
        if !whole {
            lobby.open_chat(o.key, PAGE);
        }
        whole
    });
    if whole {
        w.set_talk_to_end(w.get_talk_to_end().wrapping_add(1));
    }
}

fn clear(_: &AppWindow) {
    TALKS.with_borrow(|t| {
        if let (Some(o), Some(lobby)) = (&t.open, &t.lobby) {
            lobby.clear_chat(o.key);
        }
    });
}

/// 창에 포커스가 들어오거나 나갔다.
fn look(w: &AppWindow, focused: bool) {
    TALKS.with_borrow_mut(|t| t.looking = focused);
    seen(w);
}

/// 열어 둔 대화가 눈에 보이면 읽었다고 적는다.
fn seen(w: &AppWindow) {
    TALKS.with_borrow(|t| {
        let (Some(o), Some(lobby)) = (&t.open, &t.lobby) else {
            return;
        };
        if o.loaded && t.sees(w, &o.key) && t.unread.get(&o.key).is_some_and(|n| *n > 0) {
            lobby.read_chat(o.key);
        }
    });
}

/// 둘이 통화하는 친구가 정해지거나 바뀌었다. 그 친구와의 대화가 통화 채팅을 대신한다.
/// 셋 이상이거나 통화하지 않으면 `None`이다.
pub fn in_call_with(w: &AppWindow, friend: Option<PublicKey>) {
    let before = TALKS.with_borrow_mut(|t| std::mem::replace(&mut t.in_call, friend));
    if before == friend {
        return;
    }
    let open_key = TALKS.with_borrow(|t| t.open.as_ref().map(|o| o.key));
    if open_key.is_some() && open_key == before {
        shut(w);
    }
    if TALKS.with_borrow(|t| t.open.is_none()) {
        open_call_chat(w);
    }
    refresh(w);
}

/// 둘이 하는 통화면 그 친구와의 대화를 연다.
fn open_call_chat(w: &AppWindow) {
    let name = TALKS.with_borrow(|t| Some(t.friend(t.in_call.as_ref()?)?.name.clone()));
    if let Some(name) = name {
        open(w, &name);
    }
}

// ── 소식 ──

/// 친구가 켜지거나 꺼지거나, 이름이 바뀌거나, 없어졌을 수 있다. 친구 목록을 그린 다음에 부른다.
pub fn friends_changed(w: &AppWindow, state: &LobbyState) {
    let gone = TALKS.with_borrow_mut(|t| {
        t.friends = state
            .friends
            .iter()
            .map(|f| Friend {
                name: f.name.clone(),
                key: f.key,
                online: f.online,
                chat: f.chat,
            })
            .collect();
        t.open.as_ref().is_some_and(|o| t.friend(&o.key).is_none())
    });
    if gone {
        close(w);
    } else {
        refresh(w);
    }
}

pub fn on_event(w: &AppWindow, event: ChatEvent) {
    match event {
        ChatEvent::Counts { friend, unread, .. } => counted(w, friend, unread),
        ChatEvent::Page {
            friend,
            page,
            older,
        } => {
            if older {
                show_older(w, friend, page);
            } else {
                show_latest(w, friend, page);
            }
        }
        ChatEvent::Message { friend, message } => said(w, friend, message),
        ChatEvent::Delivered { friend, upto } => {
            TALKS.with_borrow_mut(|t| {
                for m in t
                    .open_with(&friend)
                    .into_iter()
                    .flat_map(|o| &mut o.messages)
                {
                    if m.mine && m.seq <= upto {
                        m.pending = false;
                    }
                }
            });
            refresh(w);
        }
        ChatEvent::Cleared { friend } => show_latest(w, friend, Page::default()),
    }
}

fn counted(w: &AppWindow, friend: PublicKey, count: u32) {
    let name = TALKS.with_borrow_mut(|t| {
        t.unread.insert(friend, count);
        t.friend(&friend).map(|f| f.name.clone())
    });
    let rows = w.get_friends();
    let row = rows
        .iter()
        .position(|f| Some(f.name.as_str()) == name.as_deref());
    if let Some((i, mut item)) = row.and_then(|i| Some((i, rows.row_data(i)?))) {
        item.unread = unread(&friend);
        rows.set_row_data(i, item);
    }
    seen(w);
}

fn show_latest(w: &AppWindow, friend: PublicKey, page: Page) {
    let shown = TALKS.with_borrow_mut(|t| {
        let name = t.friend(&friend)?.name.clone();
        let o = t.open_with(&friend)?;
        let who = Who::new(w, &name);
        o.lines = Rc::new(VecModel::from(lines(&page.messages, &who)));
        o.messages = page.messages;
        o.earlier = page.earlier;
        (o.loaded, o.asked, o.cut) = (true, false, false);
        Some((o.lines.clone(), o.earlier.is_some()))
    });
    let Some((lines, more)) = shown else { return };
    w.set_talk(lines.into());
    w.set_talk_more(more);
    w.set_talk_cut(false);
    w.set_talk_news(false);
    w.set_talk_to_end(w.get_talk_to_end().wrapping_add(1));
    refresh(w);
    seen(w);
}

fn show_older(w: &AppWindow, friend: PublicKey, page: Page) {
    let shown = TALKS.with_borrow_mut(|t| {
        let name = t.friend(&friend)?.name.clone();
        // 닫았다가 다시 열었으면 앞서 달라고 한 것은 버린다.
        let o = t.open_with(&friend).filter(|o| o.asked)?;
        o.asked = false;
        o.earlier = page.earlier;
        let who = Who::new(w, &name);
        // 맨 위에 있던 말은 앞말이 생겼으니 이름과 날짜를 다시 정한다.
        if let (Some(first), Some(before)) = (o.messages.first(), page.messages.last()) {
            o.lines
                .set_row_data(0, line(Some(before), first, &who, false));
        }
        for (i, l) in lines(&page.messages, &who).into_iter().enumerate() {
            o.lines.insert(i, l);
        }
        o.messages.splice(0..0, page.messages);
        while o.messages.len() > MOST {
            o.messages.pop();
            o.lines.remove(o.messages.len());
            o.cut = true;
        }
        Some((o.earlier.is_some(), o.cut))
    });
    let Some((more, cut)) = shown else { return };
    w.set_talk_grown(w.get_talk_grown().wrapping_add(1));
    w.set_talk_more(more);
    w.set_talk_cut(cut);
    refresh(w);
}

/// 새 말이 왔거나, 내가 쓴 말이 저장됐다.
fn said(w: &AppWindow, friend: PublicKey, message: Message) {
    let mine = message.mine;
    let at_end = w.get_talk_at_end();
    let just_said = TALKS.with_borrow(|t| {
        let who = Who::new(w, &t.friend(&friend)?.name);
        Some(line(None, &message, &who, false))
    });
    // 최근 말을 다시 읽어야 하는지. 열려 있지 않으면 `None`.
    let again = TALKS.with_borrow_mut(|t| {
        let name = t.friend(&friend)?.name.clone();
        // 아직 읽는 중이면 이 말도 곧 올 토막에 들어 있다.
        let o = t.open_with(&friend).filter(|o| o.loaded)?;
        if !o.cut && o.messages.len() < MOST {
            let who = Who::new(w, &name);
            o.lines.push(line(o.messages.last(), &message, &who, false));
            o.messages.push(message);
            return Some(false);
        }
        o.cut = true;
        Some(mine || at_end)
    });
    if let Some(again) = again {
        if !mine && !at_end {
            w.set_talk_news(true);
        }
        w.set_talk_cut(TALKS.with_borrow(|t| t.open.as_ref().is_some_and(|o| o.cut)));
        if again || mine {
            latest(w);
        }
        refresh(w);
    }
    if mine {
        let weak = w.as_weak();
        Timer::single_shot(PATIENCE, move || {
            if let Some(w) = weak.upgrade() {
                refresh(&w);
            }
        });
    } else if TALKS.with_borrow(|t| !t.sees(w, &friend)) {
        if TALKS.with_borrow(|t| t.in_call == Some(friend)) && !w.get_chat_open() {
            w.set_chat_unread(true);
            if let Some(line) = just_said {
                w.invoke_say(line);
            }
        }
        tell(&w.as_weak(), friend);
    }
}

/// 새 말이 왔다고 알린다. 다른 사람이 화면을 볼 수 있으니 무슨 말인지는 쓰지 않는다.
fn tell(window: &Weak<AppWindow>, friend: PublicKey) {
    let name = TALKS.with_borrow_mut(|t| {
        let name = t.friend(&friend)?.name.clone();
        let last = t.told.get(&friend);
        if last.is_some_and(|at| at.elapsed() < TELL_EVERY) {
            return None;
        }
        t.told.insert(friend, Instant::now());
        Some(name)
    });
    if let Some(name) = name {
        notify::show(window, name, "새 말이 왔어요");
    }
}

// ── 화면 모양 ──

/// 이름, "대기 중", 안내 글, 전화 단추를 지금 상황에 맞춘다.
fn refresh(w: &AppWindow) {
    TALKS.with_borrow(|t| {
        let Some((o, f)) = t.open.as_ref().and_then(|o| Some((o, t.friend(&o.key)?))) else {
            return;
        };
        w.set_talk_of_call(t.in_call == Some(o.key));
        if w.get_talking() != f.name.as_str() {
            w.set_talking(f.name.as_str().into());
        }
        w.set_talk_can_call(f.online);
        let who = Who::new(w, &f.name);
        let (now, reachable) = (now_ms(), f.online && f.chat);
        let mut any = false;
        for (i, m) in o.messages.iter().enumerate() {
            any |= m.pending;
            let late = now.saturating_sub(m.at_ms) >= PATIENCE.as_millis() as u64;
            let waiting = m.pending && (!reachable || late);
            let Some(mut l) = o.lines.row_data(i) else {
                break;
            };
            let (name, bird) = who.says(m);
            // 바뀐 줄만 다시 그린다.
            if l.waiting != waiting || l.who != *name || l.bird != bird {
                l.waiting = waiting;
                l.who = name.clone();
                l.bird = bird;
                o.lines.set_row_data(i, l);
            }
        }
        let old_app = any && f.online && !f.chat;
        w.set_talk_hint(if old_app {
            format!("{} 님이 앱을 새 판으로 바꾸면 보내져요", f.name).into()
        } else {
            SharedString::default()
        });
    });
}

fn lines(messages: &[Message], who: &Who) -> Vec<ChatLine> {
    let mut before = None;
    messages
        .iter()
        .map(|m| line(before.replace(m), m, who, false))
        .collect()
}

/// 말 한 줄. `before`는 바로 앞의 말이다.
fn line(before: Option<&Message>, m: &Message, who: &Who, waiting: bool) -> ChatLine {
    let at = local(m.at_ms);
    let new_day = before.is_none_or(|b| local(b.at_ms).date_naive() != at.date_naive());
    let goes_on = before
        .is_some_and(|b| b.mine == m.mine && b.at_ms.abs_diff(m.at_ms) < NEW_GROUP_MS && !new_day);
    let (name, bird) = who.says(m);
    ChatLine {
        who: name.clone(),
        bird,
        text: m.text.as_str().into(),
        mine: m.mine,
        first: !goes_on,
        day: if new_day {
            day_label(at, Local::now().year()).into()
        } else {
            SharedString::default()
        },
        time: time_label(at).into(),
        waiting,
    }
}

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |d| d.as_millis() as u64)
}

/// 내 컴퓨터 시간대의 시각. 나타낼 수 없는 값이면 1970년으로 본다.
fn local(ms: u64) -> DateTime<Local> {
    let at = i64::try_from(ms)
        .ok()
        .and_then(DateTime::from_timestamp_millis);
    Local.from_utc_datetime(&at.unwrap_or_default().naive_utc())
}

/// "12월 28일 월요일". 올해가 아니면 앞에 해를 붙인다.
fn day_label(t: DateTime<Local>, this_year: i32) -> String {
    let weekday = match t.weekday() {
        Weekday::Mon => "월",
        Weekday::Tue => "화",
        Weekday::Wed => "수",
        Weekday::Thu => "목",
        Weekday::Fri => "금",
        Weekday::Sat => "토",
        Weekday::Sun => "일",
    };
    let day = format!("{}월 {}일 {weekday}요일", t.month(), t.day());
    if t.year() == this_year {
        day
    } else {
        format!("{}년 {day}", t.year())
    }
}

/// "오후 10:29"
fn time_label(t: DateTime<Local>) -> String {
    let (pm, hour) = t.hour12();
    let half = if pm { "오후" } else { "오전" };
    format!("{half} {hour}:{:02}", t.minute())
}

/// 어느 친구에게든 쓰다 만 말이 있는지. 앱을 닫으면 사라진다.
pub fn is_writing(w: &AppWindow) -> bool {
    !w.get_talk_draft().trim().is_empty()
        || TALKS.with_borrow(|t| t.drafts.values().any(|d| !d.trim().is_empty()))
}

#[cfg(test)]
mod view;
