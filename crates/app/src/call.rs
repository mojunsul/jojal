//! 통화 조종: UI 버튼 → jojal-core 통화 엔진, 통화 이벤트 → 화면 속성.
//!
//! 통화 엔진은 tokio 위에서 돌고, 화면은 Slint 이벤트 루프(메인 스레드)에서 돈다.
//! 둘 사이는 채널(UI → 엔진)과 `upgrade_in_event_loop`(엔진 → UI)로만 오간다.

use std::sync::Arc;
use std::time::{Duration, Instant};

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle};
use jojal_core::camera::Camera;
use jojal_core::capture::CaptureConfig;
use jojal_core::lobby::{
    new_room, start_lobby, CallPlace, IncomingCall, LobbyEvent, LobbyHandle, LobbyOptions,
    LobbyState, RingResult,
};
use jojal_core::media_key::MediaEncryption;
use jojal_core::profile::Profile;
use jojal_core::quality::CallStats;
use jojal_core::Identity;
use jojal_core::PublicKey;
use slint::{Model, VecModel, Weak};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::camera::{self, show_face, Faces};
use crate::friends::{self, CallView};
use crate::notify;
use crate::share::{show_remote, RemoteSlot};
use crate::talk;
use crate::toast;
use crate::{AppWindow, ChatLine, PeerItem};

/// UI가 통화 조종 태스크에 보내는 일.
#[derive(Debug)]
pub enum UiCommand {
    /// 친구에게 전화를 건다. 이미 통화 중이면 이 통화로 부른다.
    CallFriend {
        name: String,
        audio: AudioMode,
        muted: bool,
    },
    /// 걸려 온 전화를 받거나 거절한다
    AnswerCall {
        call: String,
        accept: bool,
        audio: AudioMode,
        muted: bool,
    },
    /// 앱을 닫는다: 통화를 끊고 친구들에게 꺼진다고 알린 뒤 태스크를 끝낸다
    Quit,
    /// 친구 목록에서 지운다 (통화 중이면 연결도 끊는다)
    RemoveFriend(String),
    HangUp,
    SetMuted(bool),
    /// 친구 화면과 함께 오는 소리의 크기 (%, 100이 보낸 그대로)
    SetShareVolume(i32),
    /// 친구를 내보낸다 (방장만, 이름으로)
    Kick(String),
    /// 친구를 차단한다 (이름으로, 친구 목록에서도 뺀다)
    Block(String),
    SendChat(String),
    StartShare(CaptureConfig),
    StopShare,
    /// 미리 보던 카메라를 친구들에게 보인다
    StartCamera(Camera),
    StopCamera,
    /// 친구 얼굴 한 칸을 그리는 높이 (픽셀). 0이면 보지 않는다.
    SetFaceView(u32),
}

/// 통화 조종 태스크와 로비를 시작하고, 일을 보낼 입구를 돌려준다.
/// 끝낼 때는 [`UiCommand::Quit`]을 보내고 태스크를 기다린다.
pub fn spawn_controller(
    rt: &tokio::runtime::Handle,
    window: Weak<AppWindow>,
    identity: Arc<Identity>,
    profile: Profile,
    server: &str,
    faces: Arc<Faces>,
) -> anyhow::Result<(
    mpsc::UnboundedSender<UiCommand>,
    LobbyHandle,
    JoinHandle<()>,
)> {
    let (tx, rx) = mpsc::unbounded_channel();
    let _in_runtime = rt.enter();
    let (lobby, lobby_events) = start_lobby(
        identity.clone(),
        profile.clone(),
        LobbyOptions {
            default_nickname: friends::default_nickname(),
            server: server.to_owned(),
        },
    )?;
    let task = rt.spawn(run(
        rx,
        window,
        identity,
        profile,
        lobby.clone(),
        lobby_events,
        server.to_owned(),
        faces,
    ));
    Ok((tx, lobby, task))
}

/// 지금 통화와 전화의 상황. 바뀌면 화면과 로비에 알린다.
struct Phone {
    window: Weak<AppWindow>,
    lobby: LobbyHandle,
    state: Option<LobbyState>,
    incoming: Vec<IncomingCall>,
    /// 지금 통화의 방
    room: Option<String>,
    /// 통화 중에 서버가 꺼졌는지
    server_lost: bool,
    view: CallView,
    /// 전화를 받아(또는 상대가 받아) 연결을 기다리는 친구와 그만 기다릴 시각
    joining: Vec<(String, Instant)>,
    /// 이 통화에서 통화 채팅을 썼거나 셋 이상이 모인 적이 있는지. 한 통화의 채팅은 한곳에서 이어 간다.
    group_chat: bool,
    /// 이 통화의 채팅을 남길 대화 (둘이 하는 통화일 때)
    talk: Option<PublicKey>,
}

impl Phone {
    /// 받기로 한 친구와 연결되기를 기다린다. 그동안은 전화 거는 중으로 보인다.
    fn expect(&mut self, name: &str) {
        self.joining.retain(|(n, _)| n != name);
        self.joining
            .push((name.to_owned(), Instant::now() + JOIN_PATIENCE));
        if !self.view.ringing.iter().any(|n| n == name) {
            self.view.ringing.push(name.to_owned());
        }
        self.render();
    }

    /// 끝내 연결되지 않은 사람은 그만 기다린다. 그런 사람이 있었으면 true.
    fn give_up_waiting(&mut self) -> bool {
        let now = Instant::now();
        let late: Vec<String> = self
            .joining
            .iter()
            .filter(|(_, at)| *at <= now)
            .map(|(n, _)| n.clone())
            .collect();
        if late.is_empty() {
            return false;
        }
        self.joining.retain(|(n, _)| !late.contains(n));
        self.view.ringing.retain(|n| !late.contains(n));
        self.render();
        true
    }

    /// 통화 채팅으로 말이 오갔다. 이제부터 이 통화의 채팅은 남기지 않는다.
    fn chat_in_call(&mut self) {
        self.group_chat = true;
        self.render();
    }

    /// 둘이 하는 통화면 채팅을 그 친구와의 대화에 남긴다.
    ///
    /// 친구의 앱이 대화를 모르거나 서버가 꺼져 대화가 못 갈 때는, 늘 가는 통화 채팅을 그대로 쓴다.
    fn choose_chat(&mut self, state: &LobbyState) {
        self.group_chat |= self.view.members.len() > 1;
        let friend = |name: &String| {
            let found = state.friends.iter().find(|f| f.name == *name)?;
            (state.connected && found.online && found.chat).then_some(found.key)
        };
        self.talk = match self.view.members.as_slice() {
            _ if self.group_chat => None,
            // 잠깐 끊긴 동안에도 보던 대화를 둔다.
            [] => self.talk,
            [one, ..] => friend(one),
        };
    }

    fn render(&mut self) {
        let Some(state) = self.state.clone() else {
            return;
        };
        self.choose_chat(&state);
        let (view, incoming, talk) = (self.view.clone(), self.incoming.clone(), self.talk);
        ui(&self.window, move |w| {
            friends::render(w, &state, &view, &incoming);
            talk::friends_changed(w, &state);
            talk::in_call_with(w, talk);
            show_ringing(w, &view.ringing);
            toast::sync(w);
        });
    }

    /// 통화가 시작됨.
    fn started(&mut self, room: String) {
        self.room = Some(room);
        self.server_lost = false;
        (self.group_chat, self.talk) = (false, None);
        self.view = CallView {
            in_call: true,
            ..CallView::default()
        };
        self.tell_lobby();
    }

    fn ended(&mut self) {
        self.room = None;
        self.joining.clear();
        (self.group_chat, self.talk) = (false, None);
        self.view = CallView::default();
        self.lobby.set_call(None);
        self.render();
    }

    fn tell_lobby(&mut self) {
        if let Some(room) = &self.room {
            self.lobby.set_call(Some(CallPlace {
                room: room.clone(),
                server_lost: self.server_lost,
                members: self.view.members.clone(),
            }));
        }
        self.render();
    }

    fn ring(&mut self, name: &str) {
        if !self.view.ringing.iter().any(|n| n == name) {
            self.view.ringing.push(name.to_owned());
        }
        self.lobby.ring(name);
        self.render();
    }

    /// 부르던(또는 연결을 기다리던) 사람을 그만 부른다. 부르던 사람이 맞으면 true.
    fn stop_calling(&mut self, name: &str) -> bool {
        let before = self.view.ringing.len();
        self.joining.retain(|(n, _)| n != name);
        self.view.ringing.retain(|n| n != name);
        self.render();
        self.view.ringing.len() < before
    }

    fn connected(&mut self, name: &str) {
        self.joining.retain(|(n, _)| n != name);
        self.view.ringing.retain(|n| n != name);
        if !self.view.members.iter().any(|n| n == name) {
            self.view.members.push(name.to_owned());
        }
        self.tell_lobby();
    }

    fn left(&mut self, name: &str) {
        self.view.members.retain(|n| n != name);
        self.tell_lobby();
    }

    /// 통화에 나만 남았고 부르는 사람도 없는지.
    fn alone(&self) -> bool {
        self.room.is_some() && self.view.members.is_empty() && self.view.ringing.is_empty()
    }

    /// 통화하던 서버와 끊겼거나 다시 붙었다. 끊긴 동안은 친구를 더 부를 수 없게 한다.
    fn server_lost(&mut self, lost: bool) {
        self.server_lost = lost;
        self.tell_lobby();
    }

    fn is_online(&self, name: &str) -> bool {
        let mut friends = self.state.iter().flat_map(|s| &s.friends);
        friends.any(|f| f.name == name && f.online)
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    mut commands: mpsc::UnboundedReceiver<UiCommand>,
    window: Weak<AppWindow>,
    identity: Arc<Identity>,
    profile: Profile,
    lobby: LobbyHandle,
    mut lobby_events: mpsc::UnboundedReceiver<LobbyEvent>,
    server: String,
    faces: Arc<Faces>,
) {
    let mut phone = Phone {
        window: window.clone(),
        lobby: lobby.clone(),
        state: None,
        incoming: vec![],
        room: None,
        server_lost: false,
        view: CallView::default(),
        joining: vec![],
        group_chat: false,
        talk: None,
    };
    // 마지막으로 쓴 소리 설정 (동시에 전화를 걸어 상대 방으로 옮겨 갈 때 다시 쓴다)
    let mut last_audio: Option<(AudioMode, bool)> = None;
    let mut call: Call = None;
    let remote = RemoteSlot::new(window.clone());
    // 상대가 공유 중인지 (통계를 읽을지 정할 때 쓴다)
    let mut remote_sharing = false;
    // 친구 얼굴을 그리는 높이
    let mut face_view: Option<u32> = None;
    // 지난번 통계 때의 내 화면 캡처 숫자 (찍은 fps 계산용)
    let mut last_capture: Option<(std::time::Instant, jojal_core::capture::CaptureSnapshot)> = None;
    let mut stats_tick = tokio::time::interval(Duration::from_secs(2));
    stats_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let event = async {
            match call.as_mut() {
                Some((_, events)) => events.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            cmd = commands.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    UiCommand::Quit => break,
                    UiCommand::CallFriend { name, audio, muted } => {
                        last_audio = Some((audio.clone(), muted));
                        if call.is_none() {
                            if !phone.is_online(&name) {
                                ui(&window, move |w| w.set_status_text(format!("{name} 님의 앱이 지금 꺼져 있어요").into()));
                                continue;
                            }
                            let Ok(room) = new_room() else { continue };
                            call = start(&window, &identity, &profile, &server, &room, audio, muted).await;
                            if call.is_none() {
                                continue;
                            }
                            phone.started(room);
                        }
                        phone.ring(&name);
                        say(&window, format!("{name} 님에게 전화 거는 중"));
                    }
                    UiCommand::AnswerCall { call: id, accept, audio, muted } => {
                        let Some(pos) = phone.incoming.iter().position(|c| c.call == id) else { continue };
                        let info = phone.incoming.remove(pos);
                        phone.render();
                        if !accept {
                            lobby.answer_call(&id, false);
                            continue;
                        }
                        if let Some((handle, _)) = call.take() {
                            handle.hang_up().await;
                            remote_sharing = false;
                            remote.clear();
                            faces.clear();
                            ui(&window, |w| { reset_share(w); reset_peer(w); });
                            phone.ended();
                        }
                        last_audio = Some((audio.clone(), muted));
                        call = start(&window, &identity, &profile, &server, &info.room, audio, muted).await;
                        // 통화를 준비하지 못했으면(마이크가 없는 등) 상대가 기다리지 않게 거절로 답한다.
                        lobby.answer_call(&id, call.is_some());
                        if call.is_some() {
                            phone.started(info.room);
                            phone.expect(&info.name);
                        }
                    }
                    UiCommand::RemoveFriend(name) => {
                        let key = phone.state.as_ref().and_then(|s| s.friends.iter().find(|f| f.name == name)).map(|f| f.key);
                        lobby.remove_friend(&name);
                        if let (Some((handle, _)), Some(key)) = (&call, key) {
                            let _ = handle.block(key);
                        }
                        if phone.stop_calling(&name) && phone.alone() {
                            finish(&mut call, &mut phone, &window, &remote, &faces, stopped_calling(&name)).await;
                            remote_sharing = false;
                        }
                    }
                    UiCommand::HangUp => {
                        if let Some((handle, _)) = call.take() {
                            handle.hang_up().await;
                        }
                        remote_sharing = false;
                        remote.clear();
                        faces.clear();
                        phone.ended();
                        ui(&window, |w| {
                            reset_share(w);
                            reset_peer(w);
                            w.set_call_phase("idle".into());
                            w.set_status_text("통화를 끝냈어요".into());
                        });
                    }
                    UiCommand::SetMuted(muted) => {
                        if let Some((handle, _)) = &call {
                            let _ = handle.set_muted(muted);
                        }
                    }
                    UiCommand::SetShareVolume(percent) => {
                        if let Some((handle, _)) = &call {
                            let _ = handle.set_share_volume(percent as f32 / 100.0);
                        }
                    }
                    UiCommand::StartShare(config) => {
                        let Some((handle, _)) = &call else {
                            ui(&window, |w| w.set_share_starting(false));
                            continue;
                        };
                        // 캡처 객체를 만드는 동안 잠깐 막힐 수 있다 (권한 확인 등).
                        let target = config.target.label();
                        let result = tokio::task::block_in_place(|| handle.start_share(config));
                        if let Err(e) = &result {
                            log::warn!("화면 공유를 시작하지 못함 ({target}): {e:#}");
                        }
                        ui(&window, move |w| {
                            w.set_share_starting(false);
                            match result {
                                Ok(()) => w.set_sharing(true),
                                Err(e) => w.set_status_text(
                                    format!("화면 공유를 시작하지 못했어요: {e:#}").into(),
                                ),
                            }
                        });
                    }
                    UiCommand::Kick(name) => {
                        let Some((handle, _)) = &call else { continue };
                        match profile.load_friends().ok().and_then(|f| f.friends.iter().find(|x| x.name == name).map(|x| x.key)) {
                            Some(key) => {
                                let _ = handle.kick(key);
                            }
                            None => ui(&window, move |w| w.set_status_text(format!("'{name}' 친구를 찾지 못했어요").into())),
                        }
                    }
                    UiCommand::Block(name) => {
                        let key = phone.state.as_ref().and_then(|s| s.friends.iter().find(|f| f.name == name)).map(|f| f.key);
                        if let Some(key) = key {
                            lobby.block(key);
                            if let Some((handle, _)) = &call {
                                let _ = handle.block(key);
                            }
                        }
                        if phone.stop_calling(&name) && phone.alone() {
                            finish(&mut call, &mut phone, &window, &remote, &faces, stopped_calling(&name)).await;
                            remote_sharing = false;
                        }
                    }
                    UiCommand::StopShare => {
                        if let Some((handle, _)) = &call {
                            handle.stop_share();
                        }
                    }
                    UiCommand::StartCamera(camera) => {
                        // 그 사이 통화가 끝났으면 카메라를 버려 끈다.
                        let Some((handle, _)) = &call else { continue };
                        if handle.start_camera(camera).is_ok() {
                            ui(&window, |w| camera::set_mine(w, true));
                        }
                    }
                    UiCommand::StopCamera => {
                        if let Some((handle, _)) = &call {
                            handle.stop_camera();
                        }
                    }
                    UiCommand::SetFaceView(pixels) => {
                        face_view = Some(pixels);
                        if let Some((handle, _)) = &call {
                            for f in phone.state.iter().flat_map(|s| &s.friends) {
                                handle.set_camera_view(f.key, pixels);
                            }
                        }
                    }
                    UiCommand::SendChat(text) => {
                        if let Some((handle, _)) = &call {
                            if handle.send_text(text.clone()).is_ok() {
                                phone.chat_in_call();
                                ui(&window, move |w| push_chat(w, &w.get_my_nickname(), &text, true));
                            }
                        }
                    }
                }
            }
            ev = lobby_events.recv() => {
                let Some(ev) = ev else { break };
                match ev {
                    LobbyEvent::State(state) => {
                        phone.state = Some(*state);
                        phone.render();
                    }
                    LobbyEvent::IncomingCall(info) => {
                        let name = info.name.clone();
                        phone.incoming.push(info);
                        phone.render();
                        // 작은 창이 떴는지 보고 정하므로 그린 다음에 알린다.
                        notify::ring(&window, &name);
                    }
                    LobbyEvent::CallMissed { call: id, name } => {
                        if phone.incoming.iter().any(|c| c.call == id) {
                            phone.incoming.retain(|c| c.call != id);
                            notify::show(&window, "받지 못한 전화", format!("{name} 님"));
                            say(&window, format!("{name} 님의 전화를 받지 못했어요"));
                            phone.render();
                        }
                    }
                    LobbyEvent::MissedWhileBusy { name } => {
                        notify::show(&window, "통화 중에 온 전화", format!("{name} 님"));
                        say(&window, format!("통화 중에 {name} 님이 전화했어요. 친구 목록에서 부를 수 있어요"));
                    }
                    LobbyEvent::Ring { name, result } => {
                        let text = match result {
                            RingResult::Accepted => format!("{name} 님이 받았어요"),
                            RingResult::Declined => format!("{name} 님이 받지 않았어요"),
                            RingResult::Busy => format!("{name} 님은 다른 통화 중이에요"),
                            RingResult::NoAnswer => format!("{name} 님이 응답하지 않아요"),
                            RingResult::Offline => format!("{name} 님의 앱이 지금 꺼져 있어요"),
                            RingResult::Unreachable => format!("{name} 님은 이 통화로 부를 수 없어요. 끊고 새로 걸어 주세요"),
                        };
                        if result == RingResult::Accepted {
                            phone.expect(&name);
                        } else {
                            phone.view.ringing.retain(|n| *n != name);
                            phone.render();
                        }
                        say(&window, text.clone());
                        if phone.alone() {
                            finish(&mut call, &mut phone, &window, &remote, &faces, text).await;
                            remote_sharing = false;
                        }
                    }
                    LobbyEvent::JoinInstead(info) => {
                        // 서로 동시에 걸었다. 내 방을 닫고 상대 방으로 간다.
                        // 그 사이 내가 끊었으면 다시 들어가지 않는다.
                        let Some((handle, _)) = call.take() else { continue };
                        handle.hang_up().await;
                        ui(&window, |w| camera::set_mine(w, false));
                        let Some((audio, muted)) = last_audio.clone() else {
                            phone.ended();
                            continue;
                        };
                        phone.incoming.retain(|c| c.key != info.key);
                        call = start(&window, &identity, &profile, &server, &info.room, audio, muted).await;
                        if call.is_some() {
                            phone.started(info.room);
                            phone.expect(&info.name);
                        } else {
                            phone.ended();
                        }
                    }
                    LobbyEvent::FriendAdded { name, key } => {
                        if let Some((handle, _)) = &call {
                            let _ = handle.add_friend(&name, key);
                        }
                        notify::show(&window, "친구가 됐어요", format!("{name} 님"));
                        say(&window, format!("{name} 님과 친구가 됐어요"));
                    }
                    LobbyEvent::Request(p) => {
                        notify::show(&window, "친구 요청", format!("{} 님이 친구가 되고 싶어 해요", p.handle));
                    }
                    LobbyEvent::Introduced(p) => {
                        notify::show(&window, "같은 통화에 있는 사람", format!("{} 님과 친구가 되면 서로 들려요", p.handle));
                    }
                    LobbyEvent::Chat(ev) => ui(&window, move |w| talk::on_event(w, ev)),
                    LobbyEvent::Notice(text) => say(&window, text),
                }
            }
            _ = stats_tick.tick() => {
                if phone.give_up_waiting() && phone.alone() {
                    let text = "연결하지 못했어요. 잠시 뒤 다시 걸어 보세요".to_owned();
                    finish(&mut call, &mut phone, &window, &remote, &faces, text).await;
                    remote_sharing = false;
                }
                let Some((handle, _)) = &call else { continue };
                let peers = handle.stats().await.unwrap_or_default();
                // 창을 내렸는지는 알림이 오지 않아 가끔 본다.
                ui(&window, camera::report_view);
                let secure: Vec<(String, bool)> = peers
                    .iter()
                    .map(|p| (p.name.clone(), p.encryption == MediaEncryption::Ok))
                    .collect();
                ui(&window, move |w| {
                    for (name, ok) in &secure {
                        set_peer_secure(w, name, *ok);
                    }
                    refresh_secure(w);
                });
                for p in &peers {
                    for line in p.stats.camera_lines() {
                        log::info!("카메라 {} {line}", p.name);
                    }
                }
                let numbers = camera::Numbers::of(&peers);
                ui(&window, move |w| camera::set_numbers(w, &numbers));
                let mine = handle.is_sharing();
                if !mine {
                    last_capture = None;
                }
                if !mine && !remote_sharing {
                    continue;
                }
                // 자세한 숫자는 로그에만 남기고, 화면에는 해상도와 fps만 작게 보여 준다.
                let mut lines = Vec::new();
                let mut sends = Vec::new();
                if mine {
                    // 찍은 fps를 보낸 fps와 나눠 본다 (화면 쪽이 느린지 인코더 쪽이 느린지).
                    if let Some(now) = handle.share_counters() {
                        let at = std::time::Instant::now();
                        if let Some((t, prev)) = &last_capture {
                            lines.push(now.rate_line(prev, at.duration_since(*t).as_secs_f64()));
                        }
                        last_capture = Some((at, now));
                    }
                    for p in &peers {
                        if let Some(l) = p.stats.send_line() {
                            lines.push(format!("보내기 → {} {l}", p.name));
                            sends.push((p.name.clone(), p.stats.clone()));
                        }
                    }
                }
                let mut recv = None;
                if let Some(sharer) = remote.sharer() {
                    let stats = peers.iter().find(|p| p.name == sharer);
                    if let Some(l) = stats.and_then(|p| p.stats.recv_line()) {
                        lines.push(format!("받기 ← {sharer} {l}"));
                        recv = stats.map(|p| (sharer.to_owned(), p.stats.clone()));
                    }
                    #[cfg(test)]
                    {
                        *HEARD.lock().unwrap() = stats.and_then(|p| p.stats.share_level);
                    }
                }
                for l in &lines {
                    log::info!("{l}");
                }
                let text = overlay_text(&sends, recv.as_ref().map(|(n, st)| (n.as_str(), st)));
                ui(&window, move |w| w.set_share_stats(text.into()));
            }
            ev = event => {
                match ev {
                    Some(CallEvent::RemoteVideo { name, video }) => {
                        tokio::spawn(show_remote(name, video, remote.clone()));
                    }
                    Some(CallEvent::RemoteCameraVideo { name, video }) => {
                        tokio::spawn(show_face(name, video, faces.clone()));
                    }
                    Some(ev) => {
                        log::info!("{}", log_line(&ev));
                        let stopped = matches!(ev, CallEvent::Stopped { .. });
                        let mut someone_left = None;
                        match &ev {
                            CallEvent::RemoteCamera { name, on } => faces.turned(name, *on),
                            CallEvent::RemoteShareSound { name, on } => remote.set_sound(name, *on),
                            CallEvent::RemoteShare { name, sharing } => {
                                remote.set_sharing(name, *sharing);
                                remote_sharing = remote.sharer().is_some();
                            }
                            CallEvent::PeerLeft { name }
                            | CallEvent::ConnectionLost { name, .. }
                            | CallEvent::PeerKicked { name, .. }
                            | CallEvent::PeerBlocked { name } => {
                                faces.leave(name);
                                remote.set_sharing(name, false);
                                remote_sharing = remote.sharer().is_some();
                            }
                            CallEvent::Stopped { .. } => {
                                remote.clear();
                                faces.clear();
                                remote_sharing = false;
                            }
                            _ => {}
                        }
                        match &ev {
                            CallEvent::Connected { name, .. } => {
                                phone.connected(name);
                                let friend = phone.state.iter().flat_map(|s| &s.friends).find(|f| f.name == *name);
                                if let (Some(pixels), Some(f), Some((handle, _))) = (face_view, friend, &call) {
                                    handle.set_camera_view(f.key, pixels);
                                }
                            }
                            CallEvent::Chat { .. } => phone.chat_in_call(),
                            CallEvent::ServerLost => phone.server_lost(true),
                            CallEvent::ServerBack => phone.server_lost(false),
                            CallEvent::ConnectionLost { name, .. } => phone.left(name),
                            CallEvent::PeerLeft { name }
                            | CallEvent::PeerKicked { name, .. }
                            | CallEvent::PeerBlocked { name } => {
                                phone.left(name);
                                someone_left = Some(name.clone());
                            }
                            _ => {}
                        }
                        show_event(&window, ev);
                        let showing = remote_sharing;
                        let sharer = remote.sharer().unwrap_or_default();
                        let has_sound = remote.has_sound();
                        ui(&window, move |w| {
                            w.set_remote_sharing(showing);
                            w.set_share_has_sound(has_sound);
                            w.set_remote_sharer(sharer.into());
                            if !showing && !w.get_sharing() {
                                w.set_share_stats("".into());
                            }
                        });
                        if stopped {
                            call = None;
                            phone.ended();
                        }
                        if let Some(name) = someone_left.filter(|_| phone.alone()) {
                            let text = format!("{name} 님이 나가서 통화가 끝났어요");
                            finish(&mut call, &mut phone, &window, &remote, &faces, text).await;
                            remote_sharing = false;
                        }
                    }
                    None => {
                        call = None;
                        phone.ended();
                        ui(&window, |w| w.set_call_phase("idle".into()));
                    }
                }
            }
        }
    }
    if let Some((handle, _)) = call.take() {
        handle.hang_up().await;
    }
    lobby.shutdown().await;
}

/// 전화를 받은 뒤 연결될 때까지 기다리는 시간.
const JOIN_PATIENCE: Duration = Duration::from_secs(40);

type Call = Option<(CallHandle, mpsc::UnboundedReceiver<CallEvent>)>;

/// 통화를 끝내고 까닭을 보여 준다.
async fn finish(
    call: &mut Call,
    phone: &mut Phone,
    window: &Weak<AppWindow>,
    remote: &RemoteSlot,
    faces: &Faces,
    why: String,
) {
    if let Some((handle, _)) = call.take() {
        handle.hang_up().await;
    }
    remote.clear();
    faces.clear();
    phone.ended();
    ui(window, move |w| {
        reset_share(w);
        reset_peer(w);
        w.set_call_phase("idle".into());
        w.set_status_text(why.into());
    });
}

fn stopped_calling(name: &str) -> String {
    format!("{name} 님을 부르던 통화를 끝냈어요")
}

/// 상태 줄에 한마디 보여 준다.
fn say(window: &Weak<AppWindow>, text: String) {
    ui(window, move |w| w.set_status_text(text.into()));
}

async fn start(
    window: &Weak<AppWindow>,
    identity: &Arc<Identity>,
    profile: &Profile,
    server_url: &str,
    room: &str,
    audio: AudioMode,
    muted: bool,
) -> Call {
    let fail = |msg: String| {
        log::warn!("{msg}");
        ui(window, move |w| {
            w.set_call_phase("idle".into());
            w.set_status_text(msg.into());
        })
    };
    let friends = match profile.load_friends() {
        Ok(f) if !f.friends.is_empty() => f,
        Ok(_) => {
            fail("친구가 없어요. 왼쪽에서 친구를 먼저 추가하세요".into());
            return None;
        }
        Err(e) => {
            fail(format!("친구 목록을 읽지 못했어요: {e:#}"));
            return None;
        }
    };
    ui(window, |w| {
        w.set_call_phase("starting".into());
        w.set_status_text("서버에 접속하는 중...".into());
    });
    let config = CallConfig {
        server_url: server_url.to_owned(),
        room: room.to_owned(),
        ice_servers: vec![],
        audio,
        share: Default::default(),
        hide_ip: false,
    };
    match start_call(identity.clone(), friends, config).await {
        Ok((handle, events)) => {
            if muted {
                let _ = handle.set_muted(true);
            }
            ui(window, |w| {
                w.set_call_phase("in-call".into());
                w.set_status_text("통화를 시작했어요".into());
            });
            Some((handle, events))
        }
        Err(e) => {
            fail(format!("통화를 시작하지 못했어요: {e:#}"));
            None
        }
    }
}

/// 화면 위에 작게 보여 줄 공유 숫자: 해상도와 fps만. 자세한 것은 로그에만 남긴다.
///
/// 화면이 하나면 "1660×1080 60fps"만 쓰고, 둘 이상이면 누구 화면인지(받는 사람이 여럿이고
/// 크기가 다르면 누구에게인지) 앞에 붙인다.
fn overlay_text(sends: &[(String, CallStats)], recv: Option<(&str, &CallStats)>) -> String {
    let size = |w: u32, h: u32, fps: f64| format!("{w}×{h} {fps:.0}fps");
    let mut sent: Vec<(&str, String)> = sends
        .iter()
        .filter_map(|(name, st)| {
            let v = st.video_send.as_ref().filter(|v| v.width > 0)?;
            Some((name.as_str(), size(v.width, v.height, v.fps)))
        })
        .collect();
    // 모두 같은 크기로 받으면 한 줄로 충분하다.
    if sent.windows(2).all(|p| p[0].1 == p[1].1) {
        sent.truncate(1);
    }
    let received = recv.and_then(|(name, st)| {
        let r = st.video_recv.as_ref().filter(|r| r.width > 0)?;
        Some((name, size(r.width, r.height, r.fps)))
    });
    let mut lines: Vec<String> = match sent.as_slice() {
        [] => vec![],
        [(_, one)] if received.is_some() => vec![format!("내 화면 {one}")],
        [(_, one)] => vec![one.clone()],
        many => many
            .iter()
            .map(|(name, s)| format!("{name}에게 {s}"))
            .collect(),
    };
    match received {
        Some((_, s)) if lines.is_empty() => lines.push(s),
        Some((name, s)) => lines.push(format!("{name} 화면 {s}")),
        None => {}
    }
    lines.join("\n")
}

/// 통화 이벤트를 로그에 남길 글. 채팅 내용은 남기지 않는다.
fn log_line(ev: &CallEvent) -> String {
    match ev {
        CallEvent::Chat { name, .. } => format!("채팅 받음: {name}"),
        ev => format!("{ev:?}"),
    }
}

/// 내 신호가 약해서 낮췄다는 안내. 한 명에게라도 낮췄으면 보인다 (크기는 화면 위 숫자에 있다).
fn send_weak_text(lowered: bool) -> String {
    if lowered {
        "신호가 약해서 화질을 낮췄어요".into()
    } else {
        String::new()
    }
}

/// 공유하는 친구의 신호가 약해서 낮춰 보인다는 안내. 원래대로면 빈 글.
fn recv_weak_text(name: &str, height: Option<u32>) -> String {
    height
        .map(|_| format!("{name} 님 신호가 약해서 화질이 낮아졌어요"))
        .unwrap_or_default()
}

/// 친구마다 낮춘 세로 픽셀을 창에 적어 둔 것 ("이름\t픽셀" 줄들)을 읽는다.
fn parse_lowered(text: &str) -> Vec<(String, u32)> {
    text.lines()
        .filter_map(|l| {
            let (name, h) = l.rsplit_once('\t')?;
            Some((name.to_owned(), h.parse().ok()?))
        })
        .collect()
}

/// 낮춘 친구들을 적고 안내 글을 정한다.
fn set_lowered(w: &AppWindow, lowered: &[(String, u32)]) {
    let text: Vec<String> = lowered.iter().map(|(n, h)| format!("{n}\t{h}")).collect();
    w.set_lowered_to(text.join("\n").into());
    w.set_send_weak(send_weak_text(!lowered.is_empty()).into());
}

/// 통화 이벤트를 화면에 반영한다.
fn show_event(window: &Weak<AppWindow>, ev: CallEvent) {
    match ev {
        CallEvent::Joined { others_in_room } => {
            if others_in_room > 0 {
                ui(window, move |w| {
                    w.set_status_text(format!("이미 {others_in_room}명이 통화하고 있어요").into())
                });
            }
        }
        // "전화 거는 중" 안내를 그대로 둔다.
        CallEvent::WaitingForFriend => {}
        CallEvent::StrangerIgnored { .. } => ui(window, |w| {
            w.set_status_text(
                "아직 친구가 아닌 사람이 통화에 있어요. 서로 친구가 되면 들려요".into(),
            )
        }),
        CallEvent::Connecting { name } => ui(window, move |w| {
            upsert_peer(w, &name, "연결 중", false);
            w.set_status_text(format!("{name} 님과 연결하고 있어요").into());
        }),
        // 걸린 시간은 로그에만 남긴다.
        CallEvent::Connected { name, .. } => ui(window, move |w| {
            upsert_peer(w, &name, "", true);
            w.set_status_text(format!("{name} 님과 이어졌어요").into());
        }),
        CallEvent::ChatReady { .. } => ui(window, |w| w.set_chat_ready(true)),
        CallEvent::Chat { name, text } => ui(window, move |w| push_chat(w, &name, &text, false)),
        CallEvent::RemoteAudio { .. }
        | CallEvent::RemoteShareAudio { .. }
        | CallEvent::RemoteShareSound { .. } => {}
        // 받은 화면은 통화 조종 태스크가 따로 그린다.
        CallEvent::RemoteVideo { .. } => {}
        CallEvent::RemoteShare { name, sharing } => ui(window, move |w| {
            set_peer_sharing(w, &name, sharing);
            w.set_recv_weak("".into());
            w.set_status_text(
                if sharing {
                    format!("{name} 님이 화면을 공유하고 있어요")
                } else {
                    format!("{name} 님이 화면 공유를 멈췄어요")
                }
                .into(),
            );
        }),
        // 크기는 화면 위 숫자가 보여 준다.
        CallEvent::ShareStarted { .. } => ui(window, move |w| {
            set_lowered(w, &[]);
            w.set_sharing(true);
            w.set_sharing_text("내 화면을 공유하고 있어요".into());
        }),
        CallEvent::ShareResized { .. } => {}
        CallEvent::ShareStopped { reason } => ui(window, move |w| {
            set_lowered(w, &[]);
            w.set_sharing(false);
            // 시작하던 중에 멈춰도(고르기 화면 취소 등) 공유 버튼을 다시 누를 수 있게 한다.
            w.set_share_starting(false);
            w.set_sharing_text("내 화면을 공유하고 있어요".into());
            if !w.get_remote_sharing() {
                w.set_share_stats("".into());
            }
            w.set_status_text(
                match reason {
                    Some(r) => format!("화면 공유가 멈췄어요: {r}"),
                    None => "화면 공유를 멈췄어요".to_owned(),
                }
                .into(),
            );
        }),
        CallEvent::ShareLowered { name, height } => ui(window, move |w| {
            let mut lowered: Vec<(String, u32)> = parse_lowered(&w.get_lowered_to())
                .into_iter()
                .filter(|(n, _)| *n != name)
                .collect();
            if let Some(h) = height {
                lowered.push((name, h));
            }
            set_lowered(w, &lowered);
        }),
        CallEvent::RemoteShareLowered { name, height } => ui(window, move |w| {
            w.set_recv_weak(recv_weak_text(&name, height).into());
        }),
        CallEvent::PeerLeft { name } => ui(window, move |w| {
            remove_peer(w, &name);
            w.set_status_text(format!("{name} 님이 나갔어요").into());
        }),
        CallEvent::Host { name, me } => ui(window, move |w| {
            w.set_is_host(me);
            if me {
                w.set_status_text("내가 방장이에요. 이름 옆 메뉴에서 내보낼 수 있어요".into());
            } else {
                w.set_status_text(format!("{name} 님이 방장이에요").into());
            }
        }),
        CallEvent::PeerKicked { name, by } => ui(window, move |w| {
            remove_peer(w, &name);
            w.set_status_text(format!("{by} 님이 {name} 님을 내보냈어요").into());
        }),
        CallEvent::PeerBlocked { name } => ui(window, move |w| {
            remove_peer(w, &name);
        }),
        CallEvent::ConnectionLost { name, reason } => ui(window, move |w| {
            // 다시 연결을 시도하므로 칸은 남겨 둔다.
            camera::set_peer_camera(w, &name, false);
            upsert_peer(w, &name, "다시 연결 중", false);
            w.set_status_text(format!("{name} 님과 연결이 끊겼어요: {reason}").into());
        }),
        // 포워더를 거쳐 오는 화면은 공유한 사람 이름의 RemoteVideo로 따로 오므로 여기서 할 일은 없다.
        CallEvent::RelayPlan { .. } => {}
        CallEvent::RemoteCameraVideo { .. } => {}
        CallEvent::RemoteCamera { name, on } => ui(window, move |w| {
            camera::set_peer_camera(w, &name, on);
        }),
        CallEvent::CameraStopped { problem } => ui(window, move |w| {
            camera::set_mine(w, false);
            if let Some(problem) = problem {
                w.set_status_text(camera::stopped_text(&problem).into());
            }
        }),
        CallEvent::ServerLost => ui(window, |w| {
            w.set_status_text("서버와 끊겨서 다시 붙는 중이에요. 이어진 통화는 계속돼요".into())
        }),
        CallEvent::ServerBack => ui(window, |w| {
            w.set_status_text("서버와 다시 이어졌어요".into())
        }),
        CallEvent::Warning(msg) => ui(window, move |w| w.set_status_text(msg.into())),
        CallEvent::Stopped { reason } => ui(window, move |w| {
            reset_share(w);
            reset_peer(w);
            w.set_call_phase("idle".into());
            w.set_status_text(format!("통화가 끝났어요: {reason}").into());
        }),
    }
}

fn reset_share(w: &AppWindow) {
    set_lowered(w, &[]);
    w.set_recv_weak("".into());
    w.set_sharing(false);
    w.set_share_starting(false);
    w.set_remote_sharing(false);
    w.set_share_has_sound(false);
    w.set_share_volume(100);
    w.set_share_stats("".into());
}

fn reset_peer(w: &AppWindow) {
    camera::set_mine(w, false);
    w.set_is_host(false);
    with_peers(w, |model| model.clear());
    w.set_ringing(Default::default());
    w.set_remote_sharer("".into());
    refresh_connected(w);
}

/// 친구 칸을 이름으로 찾아 고치거나 새로 넣는다.
pub fn upsert_peer(w: &AppWindow, name: &str, state: &str, connected: bool) {
    let bird = bird_of(w, name).unwrap_or(1);
    with_peers(w, |model| {
        let at = find_peer(model, name);
        let old = at.and_then(|i| model.row_data(i)).unwrap_or_default();
        let item = PeerItem {
            name: name.into(),
            bird,
            state_text: state.into(),
            connected,
            secure: old.secure && connected,
            ..old
        };
        match at {
            Some(i) => model.set_row_data(i, item),
            None => model.push(item),
        }
    });
    refresh_connected(w);
}

/// 친구 목록에 있는 그 친구의 새 번호.
pub fn bird_of(w: &AppWindow, name: &str) -> Option<i32> {
    let friends = w.get_friends();
    let found = friends.iter().find(|f| f.name == name);
    found.map(|f| f.bird)
}

/// 친구가 색을 바꿨을 수 있다. 줄에 앉은 새와 지난 채팅의 새를 친구 목록과 맞춘다.
pub fn recolor(w: &AppWindow) {
    fn each<T: Clone + 'static>(
        w: &AppWindow,
        rows: &slint::ModelRc<T>,
        bird: impl Fn(&mut T) -> (&str, &mut i32),
    ) {
        for (i, mut row) in rows.iter().enumerate() {
            let (name, shown) = bird(&mut row);
            match bird_of(w, name) {
                Some(now) if now != *shown => *shown = now,
                _ => continue,
            }
            rows.set_row_data(i, row);
        }
    }
    each(w, &w.get_peers(), |p| (p.name.as_str(), &mut p.bird));
    each(w, &w.get_ringing(), |p| (p.name.as_str(), &mut p.bird));
    each(w, &w.get_chat(), |l| {
        // 내 말은 늘 0번이다. 친구와 닉네임이 같아도 바뀌지 않게 이름을 비운다.
        (if l.mine { "" } else { l.who.as_str() }, &mut l.bird)
    });
}

/// 전화를 걸어 기다리는 친구들을 줄에 흐리게 앉힌다. 연결이 시작된 친구는 이미 앉아 있으니 뺀다.
pub fn show_ringing(w: &AppWindow, names: &[String]) {
    let here: Vec<_> = w.get_peers().iter().map(|p| p.name).collect();
    let waiting = names.iter().filter(|n| here.iter().all(|h| h != *n));
    let items: Vec<PeerItem> = waiting
        .map(|n| PeerItem {
            name: n.as_str().into(),
            bird: bird_of(w, n).unwrap_or(1),
            state_text: "전화 거는 중".into(),
            ..PeerItem::default()
        })
        .collect();
    w.set_ringing(std::rc::Rc::new(VecModel::from(items)).into());
    refresh_title(w);
}

pub fn set_peer_sharing(w: &AppWindow, name: &str, sharing: bool) {
    with_peers(w, |model| {
        if let Some(i) = find_peer(model, name) {
            if let Some(mut p) = model.row_data(i) {
                p.sharing = sharing;
                model.set_row_data(i, p);
            }
        }
    });
}

/// 친구 소리·영상을 종단 간 암호화로 풀고 있는지 적어 둔다.
pub fn set_peer_secure(w: &AppWindow, name: &str, secure: bool) {
    with_peers(w, |model| {
        if let Some(i) = find_peer(model, name) {
            if let Some(mut p) = model.row_data(i) {
                if p.secure != secure {
                    p.secure = secure;
                    model.set_row_data(i, p);
                }
            }
        }
    });
}

pub fn remove_peer(w: &AppWindow, name: &str) {
    with_peers(w, |model| {
        if let Some(i) = find_peer(model, name) {
            model.remove(i);
        }
    });
    refresh_connected(w);
}

pub fn find_peer(model: &VecModel<PeerItem>, name: &str) -> Option<usize> {
    model.iter().position(|p| p.name == name)
}

pub fn with_peers(w: &AppWindow, f: impl FnOnce(&VecModel<PeerItem>)) {
    let current = w.get_peers();
    if let Some(model) = current.as_any().downcast_ref::<VecModel<PeerItem>>() {
        f(model);
        camera::seat(w);
        return;
    }
    let model = std::rc::Rc::new(VecModel::<PeerItem>::default());
    f(&model);
    w.set_peers(model.into());
    camera::seat(w);
}

/// 연결된 친구가 한 명이라도 있으면 채팅을 연다. 제목과 암호화 표시도 맞춘다.
fn refresh_connected(w: &AppWindow) {
    let any = w.get_peers().iter().any(|p| p.connected);
    w.set_peer_connected(any);
    // 연결이 시작된 친구는 전화 거는 중에서 뺀다.
    let waiting: Vec<String> = w.get_ringing().iter().map(|p| p.name.into()).collect();
    show_ringing(w, &waiting);
    refresh_secure(w);
    if !any {
        w.set_chat_ready(false);
    }
}

/// 자물쇠는 이어진 사람 모두가 암호화로 확인됐을 때만 보인다.
fn refresh_secure(w: &AppWindow) {
    let locks: Vec<bool> = w
        .get_peers()
        .iter()
        .filter(|p| p.connected)
        .map(|p| p.secure)
        .collect();
    w.set_all_secure(!locks.is_empty() && locks.iter().all(|on| *on));
}

fn refresh_title(w: &AppWindow) {
    let names =
        |m: slint::ModelRc<PeerItem>| -> Vec<String> { m.iter().map(|p| p.name.into()).collect() };
    let title = title(
        w.get_peer_connected(),
        &names(w.get_peers()),
        &names(w.get_ringing()),
    );
    w.set_call_title(title.into());
}

/// 통화 화면 제목: "지우 님과 통화 중", "4명과 통화 중".
fn title(connected: bool, here: &[String], ringing: &[String]) -> String {
    match (connected, here, ringing) {
        (true, [one], _) => format!("{one} 님과 통화 중"),
        (true, many, _) => format!("{}명과 통화 중", many.len()),
        (false, [one], []) => format!("{one} 님과 연결 중"),
        (false, [], [one]) => format!("{one} 님에게 전화 거는 중"),
        (false, [], []) => "통화를 시작하고 있어요".to_owned(),
        (false, here, ringing) => format!("{}명과 연결 중", here.len() + ringing.len()),
    }
}

pub fn push_chat(w: &AppWindow, who: &str, text: &str, mine: bool) {
    let chat = w.get_chat();
    if let Some(model) = chat.as_any().downcast_ref::<VecModel<ChatLine>>() {
        let before = model.iter().last();
        let same = before.is_some_and(|l| l.mine == mine && l.who == who);
        model.push(ChatLine {
            who: who.into(),
            bird: if mine {
                0
            } else {
                bird_of(w, who).unwrap_or(1)
            },
            text: text.into(),
            mine,
            first: !same,
            ..ChatLine::default()
        });
        if !w.get_chat_open() && !mine {
            w.set_chat_unread(true);
            if let Some(line) = model.iter().last() {
                w.invoke_say(line);
            }
        }
        w.invoke_scroll_chat_to_bottom();
    }
}

/// UI 스레드에서 화면을 바꾼다. 창이 이미 닫혔으면 아무 일도 안 한다.
fn ui(window: &Weak<AppWindow>, f: impl FnOnce(&AppWindow) + Send + 'static) {
    let _ = window.upgrade_in_event_loop(move |w| f(&w));
}

/// 시험에서 본다: 지금 보는 친구의 공유 소리가 마지막에 들린 크기
#[cfg(test)]
static HEARD: std::sync::Mutex<Option<f64>> = std::sync::Mutex::new(None);

#[cfg(test)]
mod tests;
#[cfg(test)]
mod view;
