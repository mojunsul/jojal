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
    ["USER", "USERNAME"]
        .iter()
        .find_map(|k| std::env::var(k).ok())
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
    use super::*;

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
}
