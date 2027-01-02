//! 왼쪽 친구 목록과 그 위의 알림: 닉네임, 친구 추가, 친구 목록, 받은 요청과 전화.
//!
//! 실제 일은 `jojal_core::lobby`가 한다. 여기서는 단추를 로비에 잇고, 로비 상태를 화면 모양으로 바꾼다.

use std::rc::Rc;

use jojal_core::lobby::{IncomingCall, LobbyHandle, LobbyState, Person};
use jojal_core::PublicKey;
use slint::{ComponentHandle, Global, ModelRc, SharedString, VecModel};
use tokio::sync::mpsc::UnboundedSender;

use crate::birds;
use crate::call::{self, UiCommand};
use crate::talk;
use crate::{AppWindow, Birds, FriendItem, NoticeItem, SentItem};

/// 화면에 보여 줄 통화 상황 (친구 옆 단추를 정할 때 쓴다).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallView {
    pub in_call: bool,
    /// 연결된 친구
    pub members: Vec<String>,
    /// 부르는 중인 친구
    pub ringing: Vec<String>,
}

/// 닉네임을 정하지 않았을 때 임시로 쓸 이름: 컴퓨터 사용자 이름.
pub fn default_nickname() -> String {
    user_name(|k| std::env::var(k).ok())
}

/// Mac과 Linux는 `USER`, Windows는 `USERNAME`에 있다.
fn user_name(var: impl Fn(&str) -> Option<String>) -> String {
    ["USER", "USERNAME"]
        .into_iter()
        .find_map(var)
        .unwrap_or_default()
}

/// 친구 목록 한 줄의 단추 모양.
fn action(online: bool, name: &str, call: &CallView) -> &'static str {
    if call.members.iter().any(|m| m == name) {
        "in-call"
    } else if call.ringing.iter().any(|m| m == name) {
        "ringing"
    } else if !online {
        "offline"
    } else if call.in_call {
        "invite"
    } else {
        "call"
    }
}

/// 로비 상태와 통화 상황을 화면에 반영한다 (UI 스레드에서 부른다).
pub fn render(w: &AppWindow, state: &LobbyState, call: &CallView, incoming: &[IncomingCall]) {
    w.set_my_handle(state.me.to_string().into());
    w.set_my_tag(format!("#{}", state.me.tag).into());
    if !state.nickname_chosen {
        w.set_nickname_chosen(false);
    } else if !w.get_nickname_chosen() || w.get_my_nickname() != state.me.nickname.as_str() {
        w.set_nickname_chosen(true);
    }
    if w.get_my_nickname() != state.me.nickname.as_str() {
        w.set_my_nickname(state.me.nickname.as_str().into());
        w.set_nickname_edit(state.me.nickname.as_str().into());
    }

    // 새 색은 친구로 추가한 순서로 정하고, 아직 친구가 아닌 사람은 그다음에 정한다.
    // 그래야 요청이 왔다고 친구의 색이 바뀌지 않는다.
    let others = || state.introductions.iter().chain(&state.requests);
    let mut tags: Vec<String> = state.friends.iter().map(|f| f.tag.to_string()).collect();
    tags.extend(others().map(|p| p.handle.tag.to_string()));
    let mut birds = birds::assign(&tags);
    // 스스로 고른 사람은 그 색으로 보인다. 정해 준 번호는 그대로 세어야 다른 친구의 색이 바뀌지 않는다.
    let colors = state.friends.iter().map(|f| f.color);
    for (bird, color) in birds
        .iter_mut()
        .zip(colors.chain(others().map(|p| p.color)))
    {
        *bird = color.map_or(*bird, birds::picked);
    }
    Birds::get(w).set_me(state.color.map_or(0, birds::picked));
    let (friend_birds, other_birds) = birds.split_at(state.friends.len());

    // 켜져 있는 친구를 위로. 이름 순서는 그대로 둔다.
    let mut friends: Vec<FriendItem> = state
        .friends
        .iter()
        .zip(friend_birds)
        .map(|(f, bird)| FriendItem {
            name: f.name.as_str().into(),
            bird: *bird,
            // 이름에 이미 태그가 붙어 있으면 두 번 보여 주지 않는다.
            tag: if f.name.contains('#') {
                SharedString::default()
            } else {
                format!("#{}", f.tag).into()
            },
            action: action(f.online, &f.name, call).into(),
            unread: talk::unread(&f.key),
        })
        .collect();
    friends.sort_by_key(|f| f.action == "offline");
    let online = friends.iter().filter(|f| f.action != "offline").count();
    w.set_online_count(online as i32);
    w.set_friends(model(friends));
    call::recolor(w);

    w.set_sent(model(
        state
            .sent
            .iter()
            .map(|s| SentItem {
                handle: s.handle.to_string().into(),
                text: if s.delivered {
                    format!("{} 님에게 요청을 보냈어요", s.handle.nickname)
                } else {
                    format!("{} 님이 앱을 켜면 요청이 가요", s.handle.nickname)
                }
                .into(),
            })
            .collect(),
    ));

    let mut notices: Vec<NoticeItem> = incoming
        .iter()
        .map(|c| NoticeItem {
            kind: "call".into(),
            id: c.call.as_str().into(),
            name: c.name.as_str().into(),
            bird: state
                .friends
                .iter()
                .position(|f| f.key == c.key)
                .map_or(1, |i| friend_birds[i]),
            detail: match c.others {
                0 => "전화 왔어요".into(),
                n => format!("전화 왔어요. {n}명이 통화 중").into(),
            },
        })
        .collect();
    let person = |p: &Person, bird: &i32, kind: &str, detail: String| NoticeItem {
        kind: kind.into(),
        id: p.key.to_string().into(),
        name: p.handle.nickname.as_str().into(),
        bird: *bird,
        detail: detail.into(),
    };
    let (introduced_birds, request_birds) = other_birds.split_at(state.introductions.len());
    notices.extend(
        state
            .introductions
            .iter()
            .zip(introduced_birds)
            .map(|(p, b)| {
                let by = p.introduced_by.as_deref().unwrap_or("통화 상대");
                person(p, b, "introduction", format!("{by} 님의 친구"))
            }),
    );
    // 아는 사람인지 확인할 수 있게 태그를 함께 보여 준다.
    notices.extend(
        state
            .requests
            .iter()
            .zip(request_birds)
            .map(|(p, b)| person(p, b, "request", format!("#{}", p.handle.tag))),
    );
    w.set_call_notices(incoming.len() as i32);
    w.set_introduction_notices(state.introductions.len() as i32);
    w.set_request_notices(state.requests.len() as i32);
    w.set_notices(model(notices));

    w.set_blocked(model(
        state.blocked.iter().map(SharedString::from).collect(),
    ));
    w.set_server_connected(state.connected);
    w.set_server_status(server_status(state.connected).into());
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(items)).into()
}

fn server_status(connected: bool) -> &'static str {
    if connected {
        "서버에 연결됨"
    } else {
        "서버에 연결하는 중이에요. 오래 걸리면 인터넷 연결을 확인해 주세요"
    }
}

/// 친구 목록, 알림, 설정의 단추를 잇는다. 통화를 시작하는 단추는 `main.rs`가 잇는다.
pub fn wire(window: &AppWindow, lobby: &LobbyHandle, commands: &UnboundedSender<UiCommand>) {
    let weak = window.as_weak();
    let l = lobby.clone();
    window.on_set_nickname(move |name| {
        let Some(w) = weak.upgrade() else { return };
        match l.set_nickname(&name) {
            Ok(()) => w.set_friend_error("".into()),
            Err(e) => w.set_friend_error(format!("{e}").into()),
        }
    });

    let l = lobby.clone();
    window.on_pick_bird(move |bird| {
        if let Some(color) = birds::color_of(bird) {
            l.set_color(color);
        }
    });

    let weak = window.as_weak();
    let l = lobby.clone();
    window.on_add_friend(move |handle| {
        let Some(w) = weak.upgrade() else { return };
        match l.add_friend(&handle) {
            Ok(()) => w.set_friend_error("".into()),
            Err(e) => w.set_friend_error(format!("{e}").into()),
        }
    });

    let l = lobby.clone();
    window.on_cancel_request(move |handle| {
        if let Ok(h) = handle.parse() {
            l.cancel_request(&h);
        }
    });

    // 통화 중이면 연결도 끊어야 하므로 통화 조종 태스크를 거친다.
    let tx = commands.clone();
    window.on_remove_friend(move |name| {
        let _ = tx.send(UiCommand::RemoveFriend(name.to_string()));
    });

    let l = lobby.clone();
    let key = |id: &str| id.parse::<PublicKey>().ok();
    window.on_answer_request(move |id, accept| {
        if let Some(k) = key(&id) {
            l.answer_request(k, accept);
        }
    });
    let l = lobby.clone();
    window.on_block_request(move |id| {
        if let Some(k) = key(&id) {
            l.block(k);
        }
    });
    let l = lobby.clone();
    window.on_answer_introduction(move |id, add| {
        if let Some(k) = key(&id) {
            l.answer_introduction(k, add);
        }
    });
    let l = lobby.clone();
    window.on_unblock(move |name| l.unblock(&name));
}

#[cfg(test)]
mod idle;
#[cfg(test)]
mod list;
#[cfg(test)]
mod my_bird;
#[cfg(test)]
pub mod tests {
    use std::sync::Arc;

    use jojal_core::lobby::{FriendStatus, SentStatus};
    use jojal_core::profile::{Friends, Profile};
    use jojal_core::protocol::Tag;
    use jojal_core::{Handle, Identity};
    use slint::Model;

    use super::*;
    use crate::testing::{key, on_ui, quiet_lobby, runtime, state, wait_state, window, TempDir};

    #[test]
    fn friend_actions() {
        let idle = CallView::default();
        assert_eq!(action(true, "가", &idle), "call");
        assert_eq!(action(false, "가", &idle), "offline");
        let call = CallView {
            in_call: true,
            members: vec!["가".into()],
            ringing: vec!["나".into()],
        };
        // 서버가 꺼져 접속 상태를 몰라도 통화 중인 친구는 통화 중으로 보인다.
        assert_eq!(action(false, "가", &call), "in-call");
        assert_eq!(action(true, "나", &call), "ringing");
        assert_eq!(action(true, "다", &call), "invite");
    }

    #[test]
    fn nickname_starts_as_the_user_name_of_the_computer() {
        let var = |want: &'static str| move |k: &str| (k == want).then(|| format!("{k} 값"));
        assert_eq!(user_name(var("USER")), "USER 값");
        assert_eq!(user_name(var("USERNAME")), "USERNAME 값");
        assert_eq!(user_name(|_| None), "");
        assert_eq!(default_nickname(), user_name(|k| std::env::var(k).ok()));
    }

    pub fn friend(name: &str, online: bool) -> FriendStatus {
        let key = key();
        FriendStatus {
            name: name.into(),
            key,
            tag: Tag::of(&key),
            online,
            chat: true,
            color: None,
        }
    }

    pub fn person(name: &str, by: Option<&str>) -> Person {
        let key = key();
        Person {
            key,
            handle: Handle::of(&key, name).unwrap(),
            introduced_by: by.map(Into::into),
            color: None,
        }
    }

    #[test]
    fn friends_who_are_on_come_first() {
        on_ui(|| {
            let w = window();
            let mut s = state(&key());
            s.friends = vec![
                friend("가", false),
                friend("나", true),
                friend("다", false),
                friend("라", true),
                friend("마#ABCDEF", true),
            ];
            render(&w, &s, &CallView::default(), &[]);
            let rows: Vec<_> = w.get_friends().iter().collect();
            let names: Vec<_> = rows.iter().map(|f| f.name.to_string()).collect();
            assert_eq!(names, ["나", "라", "마#ABCDEF", "가", "다"]);
            let actions: Vec<_> = rows.iter().map(|f| f.action.to_string()).collect();
            assert_eq!(actions, ["call", "call", "call", "offline", "offline"]);
            assert_eq!(rows[0].tag, format!("#{}", s.friends[1].tag).as_str());
            assert_eq!(rows[2].tag, "", "이름에 태그가 있으면 두 번 보이지 않음");
        });
    }

    #[test]
    fn my_name_is_shown_and_typing_is_not_overwritten() {
        on_ui(|| {
            let w = window();
            let me = key();
            let mut s = state(&me);
            s.nickname_chosen = false;
            render(&w, &s, &CallView::default(), &[]);
            assert!(!w.get_nickname_chosen());
            assert_eq!(
                w.get_my_handle(),
                Handle::of(&me, "나").unwrap().to_string().as_str()
            );
            assert_eq!(w.get_nickname_edit(), "나");

            // 고치는 중에 다른 까닭으로 상태가 와도 치던 글이 남는다
            w.set_nickname_edit("나래".into());
            render(&w, &s, &CallView::default(), &[]);
            assert_eq!(w.get_nickname_edit(), "나래");

            s.nickname_chosen = true;
            render(&w, &s, &CallView::default(), &[]);
            assert!(w.get_nickname_chosen());

            // 닉네임을 바꾸는 칸을 연 채로 두었다가 새 닉네임이 정해지면 닫힌다
            w.set_nickname_chosen(false);
            render(&w, &s, &CallView::default(), &[]);
            assert!(w.get_nickname_chosen());
            s.me = Handle::of(&me, "나래").unwrap();
            render(&w, &s, &CallView::default(), &[]);
            assert_eq!(w.get_my_nickname(), "나래");
        });
    }

    #[test]
    fn calls_come_before_introductions_and_requests() {
        on_ui(|| {
            let w = window();
            let mut s = state(&key());
            s.requests = vec![person("요청", None)];
            s.introductions = vec![person("소개", Some("나래")), person("소개2", None)];
            let call = |id: &str, others| IncomingCall {
                call: id.into(),
                name: "가온".into(),
                key: key(),
                others,
                room: "r".into(),
            };
            render(
                &w,
                &s,
                &CallView::default(),
                &[call("c1", 0), call("c2", 3)],
            );
            let n: Vec<_> = w.get_notices().iter().collect();
            let kinds: Vec<_> = n.iter().map(|x| x.kind.to_string()).collect();
            assert_eq!(
                kinds,
                ["call", "call", "introduction", "introduction", "request"]
            );
            assert_eq!((n[0].id.as_str(), n[0].name.as_str()), ("c1", "가온"));
            assert_eq!(n[0].detail, "전화 왔어요");
            assert!(n[1].detail.contains("3명이 통화 중"));
            assert_eq!(n[2].id, s.introductions[0].key.to_string().as_str());
            assert_eq!(n[2].detail, "나래 님의 친구");
            assert_eq!(n[3].detail, "통화 상대 님의 친구");
            assert_eq!(n[4].id, s.requests[0].key.to_string().as_str());
            assert_eq!(n[4].name, "요청");
            let tag = format!("#{}", s.requests[0].handle.tag);
            assert_eq!(n[4].detail, tag.as_str(), "아는 사람인지 태그로 확인");
            let counts = (
                w.get_call_notices(),
                w.get_introduction_notices(),
                w.get_request_notices(),
            );
            assert_eq!(counts, (2, 2, 1));
        });
    }

    #[test]
    fn sent_requests_blocked_people_and_the_server() {
        on_ui(|| {
            let w = window();
            let mut s = state(&key());
            let sent = |name: &str, delivered| SentStatus {
                handle: Handle::of(&key(), name).unwrap(),
                delivered,
            };
            s.sent = vec![sent("가", true), sent("나", false)];
            s.blocked = vec!["다".into()];
            s.connected = false;
            render(&w, &s, &CallView::default(), &[]);
            let texts: Vec<_> = w.get_sent().iter().map(|x| x.text.to_string()).collect();
            assert_eq!(
                texts,
                ["가 님에게 요청을 보냈어요", "나 님이 앱을 켜면 요청이 가요"]
            );
            assert_eq!(
                w.get_sent().row_data(0).unwrap().handle,
                s.sent[0].handle.to_string().as_str()
            );
            assert_eq!(w.get_blocked().iter().collect::<Vec<_>>(), ["다"]);
            assert_eq!(w.get_server_status(), server_status(false));
            s.connected = true;
            render(&w, &s, &CallView::default(), &[]);
            assert_eq!(w.get_server_status(), "서버에 연결됨");
        });
    }

    #[test]
    fn no_server_settings_on_the_screen() {
        let screen = [
            include_str!("../ui/app.slint"),
            include_str!("../ui/friends.slint"),
        ]
        .concat();
        for gone in [
            "서버 주소",
            "같은 집에서",
            "직접 연결",
            "공개키",
            "방에 들어가기",
            "ws://",
        ] {
            assert!(!screen.contains(gone), "설정 화면에 남아 있음: {gone}");
        }
        assert!(screen.contains("차단한 사람"));
    }

    #[test]
    fn buttons_reach_the_lobby() {
        on_ui(|| {
            let (dir, rt, w) = (TempDir::new(), runtime(), window());
            let profile = Profile::at(&dir.0);
            let (friend, bad) = (key(), key());
            let mut friends = Friends::default();
            friends.add("나래", friend).unwrap();
            friends.block_key("나쁜이", bad);
            profile.save_friends(&friends).unwrap();
            let me = Arc::new(Identity::generate().unwrap());
            let (lobby, mut events) = quiet_lobby(&rt, &me, &profile);
            let (tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
            wire(&w, &lobby, &tx);

            w.invoke_set_nickname("".into());
            assert_ne!(w.get_friend_error(), "", "빈 닉네임은 까닭을 보여 줌");
            w.invoke_set_nickname("동동".into());
            assert_eq!(w.get_friend_error(), "");
            wait_state(&mut events, "닉네임", |s| s.me.nickname == "동동");

            w.invoke_add_friend("태그없음".into());
            assert_ne!(w.get_friend_error(), "");
            let handle = Handle::of(&key(), "가온").unwrap();
            w.invoke_add_friend(handle.to_string().into());
            assert_eq!(w.get_friend_error(), "");
            wait_state(&mut events, "보낸 요청", |s| s.sent.len() == 1);
            w.invoke_cancel_request("엉뚱한 글".into());
            w.invoke_cancel_request(handle.to_string().into());
            wait_state(&mut events, "요청 취소", |s| s.sent.is_empty());

            w.invoke_unblock("나쁜이".into());
            wait_state(&mut events, "차단 풀기", |s| s.blocked.is_empty());
            w.invoke_block_request(friend.to_string().into());
            wait_state(&mut events, "차단", |s| s.blocked == ["나래"]);

            // 통화도 끊어야 해서 통화 쪽으로 보낸다
            w.invoke_remove_friend("다솜".into());
            assert!(matches!(commands.try_recv(), Ok(UiCommand::RemoveFriend(n)) if n == "다솜"));
            rt.block_on(lobby.shutdown());
        });
    }
}
