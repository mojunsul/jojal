//! 통화 조종: UI 버튼 → jojal-core 통화 엔진, 통화 이벤트 → 화면 속성.
//!
//! 통화 엔진은 tokio 위에서 돌고, 화면은 Slint 이벤트 루프(메인 스레드)에서 돈다.
//! 둘 사이는 채널(UI → 엔진)과 `upgrade_in_event_loop`(엔진 → UI)로만 오간다.

use std::sync::Arc;
use std::time::Duration;

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle};
use jojal_core::capture::CaptureConfig;
use jojal_core::media_key::MediaEncryption;
use jojal_core::profile::Profile;
use jojal_core::Identity;
use slint::{Model, VecModel, Weak};
use tokio::sync::mpsc;

use crate::share::{show_remote, RemoteSlot};
use crate::{AppWindow, ChatLine, FriendItem, PeerItem};

/// UI가 통화 조종 태스크에 보내는 일.
#[derive(Debug)]
pub enum UiCommand {
    Start {
        server_url: String,
        room: String,
        audio: AudioMode,
        muted: bool,
    },
    HangUp,
    SetMuted(bool),
    /// 친구를 내보낸다 (방장만, 이름으로)
    Kick(String),
    /// 친구를 차단한다 (이름으로, 친구 목록에서도 뺀다)
    Block(String),
    SendChat(String),
    StartShare(CaptureConfig),
    StopShare,
}

/// 통화 조종 태스크를 시작하고, 일을 보낼 입구를 돌려준다.
pub fn spawn_controller(
    rt: &tokio::runtime::Handle,
    window: Weak<AppWindow>,
    identity: Arc<Identity>,
    profile: Profile,
) -> mpsc::UnboundedSender<UiCommand> {
    let (tx, rx) = mpsc::unbounded_channel();
    rt.spawn(run(rx, window, identity, profile));
    tx
}

async fn run(
    mut commands: mpsc::UnboundedReceiver<UiCommand>,
    window: Weak<AppWindow>,
    identity: Arc<Identity>,
    profile: Profile,
) {
    let mut call: Option<(CallHandle, mpsc::UnboundedReceiver<CallEvent>)> = None;
    let remote = RemoteSlot::new(window.clone());
    // 상대가 공유 중인지 (통계를 읽을지 정할 때 쓴다)
    let mut remote_sharing = false;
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
                    UiCommand::Start { server_url, room, audio, muted } => {
                        if call.is_some() {
                            continue;
                        }
                        call = start(&window, &identity, &profile, server_url, room, audio, muted).await;
                    }
                    UiCommand::HangUp => {
                        if let Some((handle, _)) = call.take() {
                            handle.hang_up().await;
                        }
                        remote_sharing = false;
                        remote.clear();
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
                    UiCommand::StartShare(config) => {
                        let Some((handle, _)) = &call else {
                            ui(&window, |w| w.set_share_starting(false));
                            continue;
                        };
                        // 캡처 객체를 만드는 동안 잠깐 막힐 수 있다 (권한 확인 등).
                        let result = tokio::task::block_in_place(|| handle.start_share(config));
                        if let Err(e) = &result {
                            log::warn!("화면 공유를 시작하지 못함: {e:#}");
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
                        let result = profile.load_friends().and_then(|mut f| {
                            let key = f.block(&name)?;
                            profile.save_friends(&f)?;
                            Ok((key, f))
                        });
                        match result {
                            Ok((key, friends)) => {
                                if let Some((handle, _)) = &call {
                                    let _ = handle.block(key);
                                }
                                let items: Vec<(String, String)> = friends
                                    .friends
                                    .iter()
                                    .map(|f| (f.name.clone(), format!("{}…", f.key.short())))
                                    .collect();
                                ui(&window, move |w| {
                                    let model: Vec<FriendItem> = items
                                        .iter()
                                        .map(|(n, k)| FriendItem { name: n.into(), short_key: k.into() })
                                        .collect();
                                    w.set_friends(std::rc::Rc::new(VecModel::from(model)).into());
                                    w.set_status_text(format!("{name} 님을 차단했어요. 친구 목록에서도 뺐어요").into());
                                });
                            }
                            Err(e) => ui(&window, move |w| w.set_status_text(format!("차단하지 못했어요: {e:#}").into())),
                        }
                    }
                    UiCommand::StopShare => {
                        if let Some((handle, _)) = &call {
                            handle.stop_share();
                        }
                    }
                    UiCommand::SendChat(text) => {
                        if let Some((handle, _)) = &call {
                            if handle.send_text(text.clone()).is_ok() {
                                ui(&window, move |w| push_chat(w, "나", &text, true));
                            }
                        }
                    }
                }
            }
            _ = stats_tick.tick() => {
                let Some((handle, _)) = &call else { continue };
                let peers = handle.stats().await.unwrap_or_default();
                let secure: Vec<(String, bool)> = peers
                    .iter()
                    .map(|p| (p.name.clone(), p.encryption == MediaEncryption::Ok))
                    .collect();
                ui(&window, move |w| {
                    for (name, ok) in &secure {
                        set_peer_secure(w, name, *ok);
                    }
                });
                let mine = handle.is_sharing();
                if !mine && !remote_sharing {
                    continue;
                }
                let mut lines = Vec::new();
                if mine {
                    for p in &peers {
                        if let Some(l) = p.stats.send_line() {
                            lines.push(format!("보내기 → {} {l}", p.name));
                        }
                    }
                }
                if let Some(sharer) = remote.sharer() {
                    let stats = peers.iter().find(|p| p.name == sharer);
                    if let Some(l) = stats.and_then(|p| p.stats.recv_line()) {
                        lines.push(format!("받기 ← {sharer} {l}"));
                    }
                }
                for l in &lines {
                    log::info!("{l}");
                }
                let text = lines.join("\n");
                ui(&window, move |w| w.set_share_stats(text.into()));
            }
            ev = event => {
                match ev {
                    Some(CallEvent::RemoteVideo { name, video }) => {
                        tokio::spawn(show_remote(name, video, remote.clone()));
                    }
                    Some(ev) => {
                        log_event(&ev);
                        let stopped = matches!(ev, CallEvent::Stopped { .. });
                        match &ev {
                            CallEvent::RemoteShare { name, sharing } => {
                                remote.set_sharing(name, *sharing);
                                remote_sharing = remote.sharer().is_some();
                            }
                            CallEvent::PeerLeft { name }
                            | CallEvent::ConnectionLost { name, .. }
                            | CallEvent::PeerKicked { name, .. }
                            | CallEvent::PeerBlocked { name } => {
                                remote.set_sharing(name, false);
                                remote_sharing = remote.sharer().is_some();
                            }
                            CallEvent::Stopped { .. } => {
                                remote.clear();
                                remote_sharing = false;
                            }
                            _ => {}
                        }
                        show_event(&window, ev);
                        let showing = remote_sharing;
                        let sharer = remote.sharer().unwrap_or_default();
                        ui(&window, move |w| {
                            w.set_remote_sharing(showing);
                            w.set_remote_sharer(sharer.into());
                            if !showing && !w.get_sharing() {
                                w.set_share_stats("".into());
                            }
                        });
                        if stopped {
                            call = None;
                        }
                    }
                    None => {
                        call = None;
                        ui(&window, |w| w.set_call_phase("idle".into()));
                    }
                }
            }
        }
    }
    if let Some((handle, _)) = call.take() {
        handle.hang_up().await;
    }
}

async fn start(
    window: &Weak<AppWindow>,
    identity: &Arc<Identity>,
    profile: &Profile,
    server_url: String,
    room: String,
    audio: AudioMode,
    muted: bool,
) -> Option<(CallHandle, mpsc::UnboundedReceiver<CallEvent>)> {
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
            fail("친구가 없어요. 왼쪽에서 친구 공개키를 먼저 추가하세요".into());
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
        server_url,
        room: room.clone(),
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
            ui(window, move |w| {
                w.set_call_phase("in-call".into());
                w.set_status_text(format!("방 '{room}'에 들어왔어요").into());
            });
            Some((handle, events))
        }
        Err(e) => {
            fail(format!("통화를 시작하지 못했어요: {e:#}"));
            None
        }
    }
}

/// 통화 이벤트를 로그에 남긴다. 채팅 내용은 남기지 않는다.
fn log_event(ev: &CallEvent) {
    match ev {
        CallEvent::Chat { name, .. } => log::info!("채팅 받음: {name}"),
        ev => log::info!("{ev:?}"),
    }
}

/// 통화 이벤트를 화면에 반영한다.
fn show_event(window: &Weak<AppWindow>, ev: CallEvent) {
    match ev {
        CallEvent::Joined { others_in_room } => {
            if others_in_room > 0 {
                ui(window, move |w| {
                    w.set_status_text(format!("방에 {others_in_room}명이 먼저 와 있어요").into())
                });
            }
        }
        CallEvent::WaitingForFriend => ui(window, |w| {
            w.set_status_text("친구를 기다리는 중...".into());
            w.set_idle_text("친구를 기다리는 중".into());
        }),
        CallEvent::StrangerIgnored { key } => {
            let short = key.short();
            ui(window, move |w| {
                w.set_status_text(
                    format!("친구 목록에 없는 키({short}…)가 방에 있어요. 연결하지 않아요").into(),
                )
            });
        }
        CallEvent::Connecting { name } => ui(window, move |w| {
            upsert_peer(w, &name, "연결하는 중", false);
            w.set_status_text(format!("{name} 님과 연결하는 중...").into());
        }),
        CallEvent::Connected { name, elapsed } => {
            let ms = elapsed.as_millis();
            ui(window, move |w| {
                upsert_peer(w, &name, &format!("직접 연결됨 ({ms}ms)"), true);
                w.set_status_text(call_status(w).into());
            });
        }
        CallEvent::ChatReady { .. } => ui(window, |w| w.set_chat_ready(true)),
        CallEvent::Chat { name, text } => ui(window, move |w| push_chat(w, &name, &text, false)),
        CallEvent::RemoteAudio { .. } => {}
        // 받은 화면은 통화 조종 태스크가 따로 그린다.
        CallEvent::RemoteVideo { .. } => {}
        CallEvent::RemoteShare { name, sharing } => ui(window, move |w| {
            set_peer_sharing(w, &name, sharing);
            w.set_status_text(
                if sharing {
                    format!("{name} 님이 화면을 공유하고 있어요")
                } else {
                    format!("{name} 님이 화면 공유를 멈췄어요")
                }
                .into(),
            );
        }),
        CallEvent::ShareStarted { width, height } => ui(window, move |w| {
            w.set_sharing(true);
            w.set_sharing_text(format!("내 화면을 공유하고 있어요 ({width}x{height})").into());
        }),
        CallEvent::ShareResized { width, height } => ui(window, move |w| {
            w.set_sharing_text(format!("내 화면을 공유하고 있어요 ({width}x{height})").into());
        }),
        CallEvent::ShareStopped { reason } => ui(window, move |w| {
            w.set_sharing(false);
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
        CallEvent::PeerLeft { name } => ui(window, move |w| {
            remove_peer(w, &name);
            if w.get_peers().row_count() == 0 {
                w.set_idle_text("친구가 모두 나갔어요".into());
            }
            w.set_status_text(format!("{name} 님이 나갔어요").into());
        }),
        CallEvent::Host { name, me } => ui(window, move |w| {
            w.set_is_host(me);
            if me {
                w.set_status_text("내가 방장이에요. 친구 칸에서 내보낼 수 있어요".into());
            } else {
                w.set_status_text(format!("방장: {name} 님").into());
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
            upsert_peer(w, &name, "연결 끊김", false);
            w.set_status_text(format!("{name} 님과 연결이 끊겼어요: {reason}").into());
        }),
        // 포워더를 거쳐 오는 화면은 공유한 사람 이름의 RemoteVideo로 따로 오므로 여기서 할 일은 없다.
        CallEvent::RelayPlan { .. } => {}
        CallEvent::Warning(msg) => ui(window, move |w| w.set_status_text(msg.into())),
        CallEvent::Stopped { reason } => ui(window, move |w| {
            reset_share(w);
            reset_peer(w);
            w.set_call_phase("idle".into());
            w.set_status_text(format!("서버 연결이 끊겨 통화가 끝났어요: {reason}").into());
        }),
    }
}

fn reset_share(w: &AppWindow) {
    w.set_sharing(false);
    w.set_share_starting(false);
    w.set_remote_sharing(false);
    w.set_share_stats("".into());
}

fn reset_peer(w: &AppWindow) {
    w.set_is_host(false);
    with_peers(w, |model| model.clear());
    w.set_idle_text("통화 전".into());
    w.set_remote_sharer("".into());
    refresh_connected(w);
}

/// 친구 칸을 이름으로 찾아 고치거나 새로 넣는다.
fn upsert_peer(w: &AppWindow, name: &str, state: &str, connected: bool) {
    with_peers(w, |model| {
        let item = |sharing, secure| PeerItem {
            name: name.into(),
            state_text: state.into(),
            connected,
            sharing,
            secure: secure && connected,
        };
        match find_peer(model, name) {
            Some(i) => {
                let old = model.row_data(i);
                let sharing = old.as_ref().map(|p| p.sharing).unwrap_or(false);
                let secure = old.as_ref().map(|p| p.secure).unwrap_or(false);
                model.set_row_data(i, item(sharing, secure));
            }
            None => model.push(item(false, false)),
        }
    });
    refresh_connected(w);
}

fn set_peer_sharing(w: &AppWindow, name: &str, sharing: bool) {
    with_peers(w, |model| {
        if let Some(i) = find_peer(model, name) {
            if let Some(mut p) = model.row_data(i) {
                p.sharing = sharing;
                model.set_row_data(i, p);
            }
        }
    });
}

/// 친구 소리·영상을 종단 간 암호화로 풀고 있는지 칸에 표시한다.
fn set_peer_secure(w: &AppWindow, name: &str, secure: bool) {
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

fn remove_peer(w: &AppWindow, name: &str) {
    with_peers(w, |model| {
        if let Some(i) = find_peer(model, name) {
            model.remove(i);
        }
    });
    refresh_connected(w);
}

fn find_peer(model: &VecModel<PeerItem>, name: &str) -> Option<usize> {
    model.iter().position(|p| p.name == name)
}

fn with_peers(w: &AppWindow, f: impl FnOnce(&VecModel<PeerItem>)) {
    let current = w.get_peers();
    if let Some(model) = current.as_any().downcast_ref::<VecModel<PeerItem>>() {
        f(model);
        return;
    }
    let model = std::rc::Rc::new(VecModel::<PeerItem>::default());
    f(&model);
    w.set_peers(model.into());
}

/// 연결된 친구가 한 명이라도 있으면 상태 점을 켜고 채팅을 연다.
fn refresh_connected(w: &AppWindow) {
    let any = w.get_peers().iter().any(|p| p.connected);
    w.set_peer_connected(any);
    if !any {
        w.set_chat_ready(false);
    }
}

/// "OO 님과 통화 중" 또는 "N명과 통화 중".
fn call_status(w: &AppWindow) -> String {
    let names: Vec<String> = w
        .get_peers()
        .iter()
        .filter(|p| p.connected)
        .map(|p| p.name.to_string())
        .collect();
    match names.as_slice() {
        [] => "친구를 기다리는 중...".to_owned(),
        [one] => format!("{one} 님과 통화 중"),
        _ => format!("{}명과 통화 중", names.len()),
    }
}

fn push_chat(w: &AppWindow, who: &str, text: &str, mine: bool) {
    let chat = w.get_chat();
    if let Some(model) = chat.as_any().downcast_ref::<VecModel<ChatLine>>() {
        model.push(ChatLine {
            who: who.into(),
            text: text.into(),
            mine,
        });
        w.invoke_scroll_chat_to_bottom();
    }
}

/// UI 스레드에서 화면을 바꾼다. 창이 이미 닫혔으면 아무 일도 안 한다.
fn ui(window: &Weak<AppWindow>, f: impl FnOnce(&AppWindow) + Send + 'static) {
    let _ = window.upgrade_in_event_loop(move |w| f(&w));
}
