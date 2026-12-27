//! 왼쪽 친구 칸과 알림 줄: 닉네임, 친구 추가, 친구 목록, 받은 요청과 전화.
//!
//! 실제 일은 `jojal_core::lobby`가 한다. 여기서는 단추를 로비에 잇고, 로비 상태를 화면 모양으로 바꾼다.

use std::rc::Rc;

use jojal_core::lobby::{IncomingCall, LobbyHandle, LobbyState};
use jojal_core::PublicKey;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tokio::sync::mpsc::UnboundedSender;

use crate::call::UiCommand;
use crate::{AppWindow, FriendItem, NoticeItem, SentItem};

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
    if !state.nickname_chosen {
        w.set_nickname_chosen(false);
    } else if !w.get_nickname_chosen() || w.get_my_nickname() != state.me.nickname.as_str() {
        w.set_nickname_chosen(true);
    }
    if w.get_my_nickname() != state.me.nickname.as_str() {
        w.set_my_nickname(state.me.nickname.as_str().into());
        w.set_nickname_edit(state.me.nickname.as_str().into());
    }

    // 켜져 있는 친구를 위로. 이름 순서는 그대로 둔다.
    let mut friends: Vec<_> = state.friends.iter().collect();
    friends.sort_by_key(|f| f.server.is_none());
    let friends: Vec<FriendItem> = friends
        .into_iter()
        .map(|f| FriendItem {
            name: f.name.as_str().into(),
            // 이름에 이미 태그가 붙어 있으면 두 번 보여 주지 않는다.
            tag: if f.name.contains('#') {
                SharedString::default()
            } else {
                format!("#{}", f.tag).into()
            },
            action: action(f.server.is_some(), &f.name, call).into(),
        })
        .collect();
    w.set_friends(model(friends));

    w.set_sent(model(
        state
            .sent
            .iter()
            .map(|s| SentItem {
                handle: s.handle.to_string().into(),
                text: if s.delivered {
                    "수락 기다리는 중"
                } else {
                    "상대 앱이 켜지면 전달돼요"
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
            title: format!("{} 님의 전화", c.name).into(),
            detail: match c.others {
                0 => SharedString::default(),
                n => format!("이미 {n}명과 통화 중이에요").into(),
            },
        })
        .collect();
    notices.extend(state.introductions.iter().map(|p| {
        NoticeItem {
            kind: "introduction".into(),
            id: p.key.to_string().into(),
            title: format!("{} 님과는 아직 친구가 아니에요", p.handle).into(),
            detail: format!(
                "{} 님의 친구예요. 서로 친구가 되면 이 통화에서 들려요",
                p.introduced_by.as_deref().unwrap_or("통화 상대")
            )
            .into(),
        }
    }));
    notices.extend(state.requests.iter().map(|p| NoticeItem {
        kind: "request".into(),
        id: p.key.to_string().into(),
        title: format!("{} 님의 친구 요청", p.handle).into(),
        detail: "아는 사람인지 확인하고 수락하세요".into(),
    }));
    w.set_notices(model(notices));

    w.set_blocked(model(
        state.blocked.iter().map(SharedString::from).collect(),
    ));
    w.set_server_status(server_status(state).into());
    w.set_lan(state.lan);
    let saved = state.servers.first().cloned().unwrap_or_default();
    if w.get_saved_server() != saved.as_str() {
        w.set_saved_server(saved.as_str().into());
        w.set_server_edit(saved.into());
    }
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(items)).into()
}

fn server_status(state: &LobbyState) -> String {
    if state.connected.is_empty() {
        return if state.lan || !state.servers.is_empty() {
            "서버를 찾는 중이에요"
        } else {
            "서버가 없어요. 설정에서 정해 주세요"
        }
        .into();
    }
    let own = state
        .servers
        .iter()
        .find(|s| state.connected.contains(s))
        .map(|s| s.trim_start_matches("ws://"));
    match (own, state.hosting) {
        (Some(s), _) => format!("서버 PC에 연결됨 ({s})"),
        (None, true) => "연결됨 (이 앱이 서버 역할을 해요)".into(),
        (None, false) => "연결됨 (같은 집의 서버)".into(),
    }
}

/// 왼쪽 칸, 알림 줄, 설정의 단추를 잇는다. 통화를 시작하는 단추는 `main.rs`가 잇는다.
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

    let weak = window.as_weak();
    let l = lobby.clone();
    window.on_add_friend(move |handle| {
        let Some(w) = weak.upgrade() else { return };
        match l.add_friend(&handle) {
            Ok(()) => w.set_friend_error("".into()),
            Err(e) => w.set_friend_error(format!("{e}").into()),
        }
    });

    let weak = window.as_weak();
    let l = lobby.clone();
    window.on_add_friend_key(move |name, key| {
        let Some(w) = weak.upgrade() else { return };
        match l.add_friend_key(&name, &key) {
            Ok(()) => w.set_settings_error("".into()),
            Err(e) => w.set_settings_error(format!("{e}").into()),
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
    let l = lobby.clone();
    window.on_set_lan(move |on| l.set_lan(on));

    let weak = window.as_weak();
    let l = lobby.clone();
    window.on_save_server(move |url| {
        let Some(w) = weak.upgrade() else { return };
        match l.set_servers(&[url.to_string()]) {
            Ok(()) => w.set_settings_error("".into()),
            Err(e) => w.set_settings_error(format!("{e}").into()),
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use jojal_core::lobby::{FriendStatus, Person, SentStatus};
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

    fn friend(name: &str, server: Option<&str>) -> FriendStatus {
        let key = key();
        FriendStatus {
            name: name.into(),
            key,
            tag: Tag::of(&key),
            server: server.map(Into::into),
        }
    }

    #[test]
    fn friends_who_are_on_come_first() {
        on_ui(|| {
            let w = window();
            let mut s = state(&key());
            s.friends = vec![
                friend("가", None),
                friend("나", Some("ws://a")),
                friend("다", None),
                friend("라", Some("ws://a")),
                friend("마#ABCDEF", Some("ws://a")),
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
            let person = |name: &str, by: Option<&str>| {
                let key = key();
                Person {
                    key,
                    handle: Handle::of(&key, name).unwrap(),
                    introduced_by: by.map(Into::into),
                }
            };
            s.requests = vec![person("요청", None)];
            s.introductions = vec![person("소개", Some("나래")), person("소개2", None)];
            let call = |id: &str, others| IncomingCall {
                call: id.into(),
                name: "가온".into(),
                key: key(),
                others,
                server: "ws://a".into(),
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
            assert_eq!((n[0].id.as_str(), n[0].detail.as_str()), ("c1", ""));
            assert_eq!(n[0].title, "가온 님의 전화");
            assert!(n[1].detail.contains("3명과 통화 중"));
            assert_eq!(n[2].id, s.introductions[0].key.to_string().as_str());
            assert!(n[2].detail.starts_with("나래 님의 친구예요"));
            assert!(n[3].detail.starts_with("통화 상대 님의 친구예요"));
            assert_eq!(n[4].id, s.requests[0].key.to_string().as_str());
        });
    }

    #[test]
    fn sent_requests_blocked_people_and_settings() {
        on_ui(|| {
            let w = window();
            let mut s = state(&key());
            let sent = |name: &str, delivered| SentStatus {
                handle: Handle::of(&key(), name).unwrap(),
                delivered,
            };
            s.sent = vec![sent("가", true), sent("나", false)];
            s.blocked = vec!["다".into()];
            s.lan = true;
            s.servers = vec!["ws://10.0.0.2:8787".into()];
            render(&w, &s, &CallView::default(), &[]);
            let texts: Vec<_> = w.get_sent().iter().map(|x| x.text.to_string()).collect();
            assert_eq!(texts, ["수락 기다리는 중", "상대 앱이 켜지면 전달돼요"]);
            assert_eq!(
                w.get_sent().row_data(0).unwrap().handle,
                s.sent[0].handle.to_string().as_str()
            );
            assert_eq!(w.get_blocked().iter().collect::<Vec<_>>(), ["다"]);
            assert!(w.get_lan());
            assert_eq!(w.get_saved_server(), "ws://10.0.0.2:8787");
            assert_eq!(w.get_server_edit(), "ws://10.0.0.2:8787");

            // 주소를 고치는 중이면 그대로 두고, 저장된 주소가 바뀌면 따라간다
            w.set_server_edit("ws://10".into());
            render(&w, &s, &CallView::default(), &[]);
            assert_eq!(w.get_server_edit(), "ws://10");
            s.servers.clear();
            render(&w, &s, &CallView::default(), &[]);
            assert_eq!(
                (w.get_saved_server(), w.get_server_edit()),
                Default::default()
            );
        });
    }

    #[test]
    fn no_server_settings_on_the_screen() {
        let screen = include_str!("../ui/app.slint");
        for gone in ["서버 주소", "같은 집에서", "직접 연결", "공개키", "방에 들어가기", "ws://"] {
            assert!(!screen.contains(gone), "설정 화면에 남아 있음: {gone}");
        }
        assert!(screen.contains("차단한 사람"));
    }

    #[test]
    fn server_status_says_where_we_are_connected() {
        let mut s = state(&key());
        assert!(server_status(&s).starts_with("서버가 없어요"));
        s.lan = true;
        assert_eq!(server_status(&s), "서버를 찾는 중이에요");
        s.lan = false;
        s.servers = vec!["ws://10.0.0.1:1".into(), "ws://10.0.0.2:2".into()];
        assert_eq!(server_status(&s), "서버를 찾는 중이에요");
        s.connected = vec!["ws://127.0.0.1:3".into()];
        assert_eq!(server_status(&s), "연결됨 (같은 집의 서버)");
        s.hosting = true;
        assert_eq!(server_status(&s), "연결됨 (이 앱이 서버 역할을 해요)");
        s.connected.push("ws://10.0.0.2:2".into());
        assert_eq!(server_status(&s), "서버 PC에 연결됨 (10.0.0.2:2)");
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

            w.invoke_add_friend_key("다솜".into(), "키가 아님".into());
            assert_ne!(w.get_settings_error(), "");
            w.invoke_add_friend_key("다솜".into(), key().to_string().into());
            assert_eq!(w.get_settings_error(), "");
            wait_state(&mut events, "키로 추가", |s| {
                s.friends.iter().any(|f| f.name == "다솜")
            });

            w.invoke_unblock("나쁜이".into());
            wait_state(&mut events, "차단 풀기", |s| s.blocked.is_empty());
            w.invoke_block_request(friend.to_string().into());
            wait_state(&mut events, "차단", |s| s.blocked == ["나래"]);

            w.invoke_save_server("ftp://x".into());
            assert_ne!(w.get_settings_error(), "");
            // 아무도 듣지 않는 주소라 이 컴퓨터 밖으로 나가지 않는다
            w.invoke_save_server("ws://127.0.0.1:1".into());
            assert_eq!(w.get_settings_error(), "");
            wait_state(&mut events, "서버 주소", |s| {
                s.servers == ["ws://127.0.0.1:1"]
            });

            // 통화도 끊어야 해서 통화 쪽으로 보낸다
            w.invoke_remove_friend("다솜".into());
            assert!(matches!(commands.try_recv(), Ok(UiCommand::RemoveFriend(n)) if n == "다솜"));
            rt.block_on(lobby.shutdown());
        });
    }
}
