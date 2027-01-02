//! 견본 화면: 꾸며 낸 친구들로 화면을 채워 창을 띄우거나 그림으로 저장한다.
//!
//! 디자인을 볼 때만 쓴다 (`--sample home --snapshot home.bmp`). 서버에 접속하지 않고
//! 신원 키, 친구 목록, 설정을 읽거나 쓰지 않는다.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use jojal_core::chat::{ChatEvent, Message, Page};
use jojal_core::lobby::{FriendStatus, LobbyState, Person, SentStatus};
use jojal_core::protocol::Tag;
use jojal_core::{Handle, Identity, PublicKey};
use slint::{ComponentHandle, Global, Image, Model, ModelRc, VecModel};

use crate::call;
use crate::camera;
use crate::friends::{self, CallView};
use crate::talk;
use crate::{AppWindow, ChatLine, NoticeItem, ShareSource, Theme, ThemeMode, UpdateState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Sample {
    /// 평소: 친구 목록과 친구 요청
    Home,
    /// 닉네임을 정하기 전
    Nickname,
    /// 친구가 아직 없음
    First,
    /// 친구 추가
    Add,
    /// 설정
    Settings,
    /// 내 새의 색 고르기. 친구들도 저마다 고른 색이다.
    Bird,
    /// 내 새의 색을 팔레트와 색상 코드로 고르기
    BirdCustom,
    /// 바탕과 비슷한 색을 고른 친구들과 통화 중
    CallColors,
    /// 마이크와 스피커
    Sound,
    /// 정보
    About,
    /// 네 명과 통화 중
    Call,
    /// 한 명과 통화 중, 채팅을 접음
    CallOne,
    /// 일곱 명과 통화 중 (한 명은 화면 공유, 한 명은 전화 거는 중), 채팅을 접음
    CallSeven,
    /// 친구 화면 보기
    Watch,
    /// 친구 화면을 보다가 화면 공유 버튼을 가리킴 (한 번에 한 사람만 공유한다)
    WatchTaken,
    /// 전체 화면에서 화면 공유 버튼을 가리킴
    FullTaken,
    /// 친구 화면을 보며 채팅과 목록을 펴고 내 화면도 공유
    WatchAll,
    /// 공유할 화면 고르기
    Pick,
    /// 친구 신호가 약해서 낮춰 받는 화면 보기
    WatchWeak,
    /// 전체 화면으로 보기: 조작 버튼이 떠 있음
    Full,
    /// 전체 화면으로 어두운 화면 보기
    FullDark,
    /// 전체 화면에서 가만히 있을 때 (5초 뒤)
    FullQuiet,
    /// 전체 화면에서 채팅을 엶
    FullChat,
    /// 전체 화면에서 말과 전화가 옴
    FullCall,
    /// 친구 화면을 보며 공유 소리 크기 막대를 엶
    WatchVolume,
    /// 전체 화면에서 공유 소리 크기 막대를 엶
    FullVolume,
    /// 내 신호가 약해서 낮춰 보내며 공유
    ShareWeak,
    /// 전화가 옴 (작은 창은 4초 뒤에 뜬다)
    Ring,
    /// 통화 밖의 대화: 켜져 있는 친구와 이야기하는데 다른 친구의 말이 와 있음
    Talk,
    /// 꺼져 있는 친구에게 써 둔 말이 기다림
    TalkWaiting,
    /// 통화하면서 다른 친구와의 대화를 봄
    TalkInCall,
    /// 새들 옆에 안 읽은 말의 수
    Unread,
    /// 네 명과 통화하는데 둘과 내가 카메라를 켬
    Faces,
    /// 일곱 명이 모두 카메라를 켬
    FacesAll,
    /// 친구 화면을 보며 얼굴이 옆에 있음
    WatchFaces,
    /// 친구 화면을 보며 채팅을 펴서 얼굴이 그 위에 있음
    WatchFacesChat,
    /// 전체 화면에서 얼굴이 떠 있음
    FullFaces,
    /// 카메라를 켜기 전에 내 모습 보기
    CameraReady,
    /// 카메라가 허용되지 않음
    CameraDenied,
    /// 새 버전이 있음
    Update,
    /// 새 버전을 받는 중
    UpdateLoading,
    /// 업데이트하지 못함
    UpdateFailed,
    /// 정보에서 본 새 버전
    AboutUpdate,
}

impl Sample {
    fn members(self) -> &'static [&'static str] {
        match self {
            Self::Call
            | Self::Watch
            | Self::WatchTaken
            | Self::FullTaken
            | Self::WatchAll
            | Self::Pick
            | Self::WatchWeak
            | Self::Full
            | Self::FullDark
            | Self::FullQuiet
            | Self::FullChat
            | Self::FullCall
            | Self::WatchVolume
            | Self::FullVolume
            | Self::ShareWeak
            | Self::Faces
            | Self::WatchFaces
            | Self::WatchFacesChat
            | Self::FullFaces
            | Self::CameraReady
            | Self::CameraDenied => &["지우", "harin", "민재", "도윤"],
            Self::CallOne => &["지우"],
            Self::CallColors => &["지우", "harin", "민재", "도윤", "yuna"],
            Self::TalkInCall => &["harin", "민재"],
            Self::FacesAll => &["지우", "harin", "민재", "도윤", "yuna", "서준", "박감자"],
            Self::CallSeven => &["지우", "harin", "민재", "도윤", "yuna", "서준"],
            _ => &[],
        }
    }

    fn full(self) -> bool {
        matches!(
            self,
            Self::Full
                | Self::FullDark
                | Self::FullQuiet
                | Self::FullChat
                | Self::FullCall
                | Self::FullTaken
                | Self::FullVolume
                | Self::FullFaces
        )
    }

    /// 모두 새의 색을 직접 고른 견본인지
    fn picked_colors(self) -> bool {
        matches!(self, Self::Bird | Self::BirdCustom | Self::CallColors)
    }

    /// 카메라를 켠 친구의 수. 있으면 나도 켰다.
    fn faces(self) -> usize {
        match self {
            Self::Faces | Self::WatchFaces | Self::WatchFacesChat | Self::FullFaces => 2,
            Self::FacesAll => 7,
            _ => 0,
        }
    }
}

fn key() -> Result<PublicKey> {
    Ok(Identity::generate()?.public_key())
}

/// 친구 이름, 켜져 있는지, 새 번호
const FRIENDS: [(&str, bool, i32); 8] = [
    ("지우", true, 1),
    ("harin", true, 2),
    ("민재", true, 3),
    ("도윤", true, 4),
    ("yuna", true, 5),
    ("서준", false, 6),
    ("오리너구리", false, 9),
    ("박감자", false, 8),
];

fn lobby(requests: &[&str]) -> Result<LobbyState> {
    let friends = FRIENDS.iter().map(|(name, online, _)| {
        let key = key()?;
        Ok(FriendStatus {
            name: (*name).into(),
            key,
            tag: Tag::of(&key),
            online: *online,
            chat: true,
            color: None,
        })
    });
    let requests = requests.iter().map(|name| {
        let key = key()?;
        Ok(Person {
            key,
            handle: Handle::of(&key, name)?,
            introduced_by: None,
            color: None,
        })
    });
    Ok(LobbyState {
        me: Handle::of(&key()?, "동균")?,
        nickname_chosen: true,
        color: None,
        friends: friends.collect::<Result<_>>()?,
        requests: requests.collect::<Result<_>>()?,
        introductions: vec![],
        sent: vec![],
        blocked: vec![],
        connected: true,
    })
}

/// 나와 친구들이 새의 색을 고른다: 흰색, 전깃줄 뒤의 초록과 비슷한 색, 검정, 연노랑.
fn pick_colors(state: &mut LobbyState) -> Result<()> {
    state.color = Some("#6FA6CC".parse()?);
    let colors = ["#FFFFFF", "#7FAE9C", "#2F4C42", "#000000", "#FFF0A6"];
    for (friend, color) in state.friends.iter_mut().zip(colors) {
        friend.color = Some(color.parse()?);
    }
    Ok(())
}

/// 시안과 견주기 쉽게 새 색을 시안과 똑같이 맞춘다 (진짜 앱은 태그로 정한다).
fn same_birds_as_the_design(w: &AppWindow) {
    let friends = w.get_friends();
    for i in 0..friends.row_count() {
        let Some(mut f) = friends.row_data(i) else {
            continue;
        };
        if let Some((_, _, bird)) = FRIENDS.iter().find(|(n, _, _)| f.name == *n) {
            f.bird = *bird;
            friends.set_row_data(i, f);
        }
    }
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(items)).into()
}

fn ringing_friend(name: &str, bird: i32) -> NoticeItem {
    NoticeItem {
        kind: "call".into(),
        id: "1".into(),
        name: name.into(),
        bird,
        detail: "전화 왔어요".into(),
    }
}

/// 친구가 공유한 편집기처럼 보이는 그림.
fn screen_picture(dark: bool) -> Result<Image> {
    let [page, side, ink] = if dark {
        ["#1E1F22", "#2B2D30", "#8C9096"]
    } else {
        ["#FBFAF6", "#EFEEEA", "#8A8F8C"]
    };
    let mut lines = String::new();
    for i in 0..26 {
        let (x, width) = (300 + i * 7 % 4 * 40, 180 + i * 53 % 420);
        let y = 70 + i * 24;
        lines +=
            &format!(r##"<rect x="{x}" y="{y}" width="{width}" height="9" rx="3" fill="{ink}"/>"##);
    }
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1920" height="1080" viewBox="0 0 1280 720"><rect width="1280" height="720" fill="{page}"/><rect width="240" height="720" fill="{side}"/>{lines}</svg>"##
    );
    Image::load_from_svg_data(svg.as_bytes()).context("견본 그림을 만들지 못했어요")
}

/// 카메라에 비친 사람처럼 보이는 그림. 사람마다 색이 다르다.
fn face_picture(person: usize) -> Result<Image> {
    let (wall, shirt, hair) = [
        ("#8C7B6B", "#3E5C76", "#2B211C"),
        ("#6E7F80", "#A65E2E", "#3A2A20"),
        ("#9A8FA3", "#2F4B3C", "#1E1A1A"),
        ("#7C8A6A", "#5B4B8A", "#5A3B22"),
        ("#A08A72", "#7A2E3A", "#2A2320"),
        ("#6A7690", "#C2A14A", "#17171A"),
        ("#88766F", "#4E7D7A", "#40302A"),
        ("#77838C", "#8A5A44", "#241D1B"),
    ][person % 8];
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360" viewBox="0 0 640 360"><rect width="640" height="360" fill="{wall}"/><rect x="430" y="0" width="150" height="190" fill="#FFFFFF" opacity="0.18"/><path d="M130 360 C140 270 240 250 320 250 S500 270 510 360 Z" fill="{shirt}"/><rect x="288" y="205" width="64" height="70" rx="28" fill="#D9A98A"/><ellipse cx="320" cy="150" rx="70" ry="86" fill="#E8BD9E"/><path d="M244 150 C236 40 404 40 396 150 C388 100 360 92 320 92 S252 100 244 150 Z" fill="{hair}"/></svg>"##
    );
    Image::load_from_svg_data(svg.as_bytes()).context("견본 얼굴을 만들지 못했어요")
}

/// 앞의 친구들과 나의 카메라를 켠다.
fn turn_cameras_on(w: &AppWindow, members: &[&str], count: usize) -> Result<()> {
    camera::set_mine(w, true);
    camera::set_picture(w, 0, face_picture(0)?);
    for (i, name) in members.iter().take(count).enumerate() {
        let place = i as u8 + 1;
        camera::set_peer_camera(w, name, true);
        camera::show_as_face(w, name, place);
        camera::set_picture(w, place, face_picture(i + 1)?);
    }
    // 친구마다 보내고 받는 크기가 조금씩 다르다.
    let size = if count > 2 { "480×270" } else { "1280×720" };
    let mut numbers = vec![slint::SharedString::default(); crate::gpu_video::FACES];
    for (place, text) in numbers.iter_mut().enumerate().take(count + 1) {
        *text = format!("{size} {}fps", 30 - place % 2).into();
    }
    w.set_face_numbers(model(numbers));
    Ok(())
}

/// 마우스를 아래쪽 버튼 줄의 화면 공유에 둔다. 진짜 마우스가 움직이면 풀리므로 자꾸 다시 둔다.
fn point_at_share(w: slint::Weak<AppWindow>) {
    slint::Timer::single_shot(Duration::from_millis(300), move || {
        if let Some(window) = w.upgrade() {
            let size = window.window().size();
            let size = size.to_logical(window.window().scale_factor());
            let (left, up) = if window.get_full_view() {
                (89.0, 85.0)
            } else {
                (-40.0, 33.0)
            };
            let position = slint::LogicalPosition::new(size.width / 2.0 - left, size.height - up);
            let moved = slint::platform::WindowEvent::PointerMoved { position };
            window.window().dispatch_event(moved);
            point_at_share(w);
        }
    });
}

/// 창을 견본으로 채운다.
pub fn fill(w: &AppWindow, sample: Sample) -> Result<()> {
    let members = sample.members();
    let ringing = if sample == Sample::CallSeven {
        vec!["박감자".to_owned()]
    } else {
        vec![]
    };
    let view = CallView {
        in_call: !members.is_empty(),
        members: members.iter().map(|m| (*m).to_owned()).collect(),
        ringing: ringing.clone(),
    };
    let requests: &[&str] = if sample == Sample::Home {
        &["나은"]
    } else {
        &[]
    };
    let mut state = lobby(requests)?;
    if matches!(sample, Sample::Nickname | Sample::First) {
        state.friends.clear();
        state.nickname_chosen = sample == Sample::First;
    }
    if sample == Sample::Add {
        state.sent = vec![SentStatus {
            handle: Handle::of(&key()?, "태오")?,
            delivered: true,
        }];
    }
    if sample.picked_colors() {
        pick_colors(&mut state)?;
    }
    friends::render(w, &state, &view, &[]);
    w.set_show_add(sample == Sample::Add);
    w.set_show_settings(sample == Sample::Settings);
    w.set_show_bird(matches!(sample, Sample::Bird | Sample::BirdCustom));
    w.set_bird_custom(sample == Sample::BirdCustom);
    w.set_show_sound(sample == Sample::Sound);
    w.set_show_about(matches!(sample, Sample::About | Sample::AboutUpdate));
    show_update(w, sample);
    if !sample.picked_colors() {
        same_birds_as_the_design(w);
    }
    if sample == Sample::Ring {
        w.set_notices(model(vec![ringing_friend("지우", 1)]));
        w.set_call_notices(1);
        // 그사이 다른 앱을 앞에 두고, 그 앱의 입력을 빼앗지 않는지 볼 수 있게 조금 뒤에 띄운다.
        let weak = w.as_weak();
        slint::Timer::single_shot(Duration::from_secs(4), move || {
            if let Some(w) = weak.upgrade() {
                crate::toast::sync(&w);
            }
        });
    }
    if !members.is_empty() {
        w.set_call_phase("in-call".into());
        w.set_chat_open(matches!(
            sample,
            Sample::Call
                | Sample::Pick
                | Sample::TalkInCall
                | Sample::Faces
                | Sample::FacesAll
                | Sample::CameraReady
                | Sample::CameraDenied
        ));
        for (i, name) in members.iter().enumerate() {
            let on = i != 3 || sample.faces() > 0;
            call::upsert_peer(w, name, if on { "" } else { "연결 중" }, on);
            call::set_peer_secure(w, name, on);
        }
        if sample == Sample::CallSeven {
            call::set_peer_sharing(w, "harin", true);
            w.set_muted(true);
        }
        call::show_ringing(w, &ringing);
        if sample.faces() > 0 {
            turn_cameras_on(w, members, sample.faces())?;
        }
        if matches!(sample, Sample::CameraReady | Sample::CameraDenied) {
            show_camera_sheet(w, sample == Sample::CameraDenied)?;
        }
        w.set_all_secure(true);
        w.set_chat_ready(true);
        if sample == Sample::Pick {
            let row = |name: &str, screen| ShareSource {
                name: name.into(),
                screen,
            };
            w.set_share_sources(model(vec![
                row("화면 전체", true),
                row("Main.java - algo-study", false),
                row("최단경로 정리 - Chrome", false),
                row("메모", false),
            ]));
            w.set_share_fps_options(model(vec!["30fps".into(), "60fps".into()]));
            w.set_share_fps_index(1);
            w.set_share_source_index(1);
            w.set_share_audio(false);
            w.set_share_picker_open(true);
        }
        if sample.full()
            || matches!(
                sample,
                Sample::Watch
                    | Sample::WatchAll
                    | Sample::WatchWeak
                    | Sample::WatchTaken
                    | Sample::WatchVolume
                    | Sample::WatchFaces
                    | Sample::WatchFacesChat
            )
        {
            call::set_peer_sharing(w, "지우", true);
            w.set_remote_sharer("지우".into());
            w.set_remote_frame(screen_picture(sample == Sample::FullDark)?);
            w.set_share_stats("1920×1080 60fps".into());
            w.set_remote_sharing(true);
            w.set_share_has_sound(true);
        }
        if sample == Sample::WatchVolume {
            w.set_share_volume(60);
            // 화면을 보기 시작하면 닫히므로 그 뒤에 연다.
            let weak = w.as_weak();
            slint::Timer::single_shot(Duration::from_millis(100), move || {
                if let Some(w) = weak.upgrade() {
                    w.set_volume_open(true);
                }
            });
        }
        if matches!(sample, Sample::WatchTaken | Sample::FullTaken) {
            point_at_share(w.as_weak());
        }
        if sample == Sample::WatchWeak {
            w.set_recv_weak("지우 님 신호가 약해서 화질이 낮아졌어요".into());
        }
        if sample == Sample::ShareWeak {
            w.set_sharing(true);
            w.set_share_stats("1280×720 60fps".into());
            w.set_send_weak("신호가 약해서 화질을 낮췄어요".into());
        }
        if sample.full() {
            // 화면을 보기 시작한 뒤에 들어간다.
            let weak = w.as_weak();
            slint::Timer::single_shot(Duration::from_millis(100), move || {
                if let Some(w) = weak.upgrade() {
                    w.invoke_open_full();
                    w.set_chat_open(sample == Sample::FullChat);
                    if sample == Sample::FullVolume {
                        w.set_share_volume(60);
                        w.set_volume_open(true);
                    }
                    if sample == Sample::FullCall {
                        call::push_chat(&w, "harin", "오 통과", false);
                        w.set_calls_here(model(vec![ringing_friend("yuna", 5)]));
                    }
                }
            });
        }
        if matches!(sample, Sample::WatchAll | Sample::WatchFacesChat) {
            w.set_sharing(sample == Sample::WatchAll);
            // 화면을 보기 시작하면 접히므로 접힌 뒤에 편다.
            let weak = w.as_weak();
            slint::Timer::single_shot(Duration::from_millis(100), move || {
                if let Some(w) = weak.upgrade() {
                    w.set_chat_open(true);
                    w.set_list_open(sample == Sample::WatchAll);
                }
            });
        }
        for (who, text) in [
            ("동균", "지금 화면에 15번째 줄?"),
            ("지우", "ㅇㅇ 거기"),
            ("민재", "아 나도 넣을 때 했네"),
            ("민재", "ㅋㅋㅋ 이러니까 안 되지"),
            ("도윤", "나 물 좀 떠올게"),
            ("harin", "오 통과"),
        ] {
            call::push_chat(w, who, text, who == "동균");
        }
    }
    show_talk(w, sample, &state);
    Ok(())
}

fn show_update(w: &AppWindow, sample: Sample) {
    let (state, detail) = match sample {
        Sample::About => (UpdateState::Latest, ""),
        Sample::Update | Sample::AboutUpdate => (UpdateState::Available, "1월 2일 버전"),
        Sample::UpdateLoading => (UpdateState::Downloading, "1월 2일 버전"),
        Sample::UpdateFailed => (UpdateState::Failed, "인터넷 연결을 확인해 주세요"),
        _ => return,
    };
    w.set_build_label("0.1.0 (2026-12-30 523de0b)".into());
    w.set_update_works(true);
    w.set_update_state(state);
    w.set_update_detail(detail.into());
    w.set_update_progress(0.4);
}

fn show_camera_sheet(w: &AppWindow, denied: bool) -> Result<()> {
    if denied {
        w.set_camera_problem("카메라를 쓸 수 없어요".into());
        w.set_camera_hint("시스템 설정에서 Jojal에 카메라를 허용해 주세요.".into());
        w.set_camera_can_allow(true);
    } else {
        camera::set_picture(w, 0, face_picture(0)?);
        w.set_camera_ready(true);
    }
    w.set_cameras(model(vec!["FaceTime HD 카메라".into()]));
    w.set_camera_sheet_open(true);
    Ok(())
}

/// 통화 밖의 대화와 안 읽은 수.
fn show_talk(w: &AppWindow, sample: Sample, state: &LobbyState) {
    let friend = match sample {
        Sample::Talk | Sample::TalkInCall => "지우",
        Sample::TalkWaiting => "서준",
        Sample::Unread => "",
        _ => return,
    };
    talk::friends_changed(w, state);
    let key = |name: &str| state.friends.iter().find(|f| f.name == name).map(|f| f.key);
    for (name, unread) in [("민재", 2), ("오리너구리", 1)] {
        if let Some(friend) = key(name) {
            let waiting = 0;
            talk::on_event(
                w,
                ChatEvent::Counts {
                    friend,
                    unread,
                    waiting,
                },
            );
        }
    }
    let Some(friend_key) = key(friend) else {
        return;
    };
    let now = chrono::Local::now().timestamp_millis() as u64;
    let minute = 60_000;
    let yesterday = now - 24 * 60 * minute;
    let mut messages = vec![];
    for (mine, at, text) in [
        (false, yesterday, "내일 저녁에 시간 돼?"),
        (true, yesterday + minute, "ㅇㅇ 8시 이후면 언제든"),
        (true, yesterday + minute, "근데 뭐 하게"),
        (false, yesterday + 9 * minute, "그냥 오랜만에 떠들자고 ㅋㅋ"),
        (
            false,
            now - 40 * minute,
            "나 지금 버스 탔어. 집에 가면 9시쯤 될 것 같은데 그때 전화해도 돼? 늦으면 미리 말할게",
        ),
        (true, now - 12 * minute, "그래 천천히 와"),
        (true, now - 11 * minute, "오면 불러줘"),
    ] {
        messages.push(Message {
            mine,
            seq: messages.len() as u64 + 1,
            at_ms: at,
            text: text.into(),
            pending: sample == Sample::TalkWaiting && at > now - 30 * minute,
        });
    }
    talk::open(w, friend);
    let page = Page {
        messages,
        earlier: None,
    };
    talk::on_event(
        w,
        ChatEvent::Page {
            friend: friend_key,
            page,
            older: false,
        },
    );
}

/// 견본 창을 띄운다. `snapshot`이 있으면 그림으로 저장하고 닫고, 없으면 `seconds`초 동안 열어 둔다.
pub fn run(sample: Sample, dark: bool, snapshot: Option<&Path>, seconds: u64) -> Result<i32> {
    let window = AppWindow::new().context("창을 만들지 못했어요")?;
    crate::prepare(&window);
    window.set_chat(model(Vec::<ChatLine>::new()));
    if dark {
        Theme::get(&window).set_mode(ThemeMode::Dark);
    }
    window.show().context("창을 띄우지 못했어요")?;
    // 진짜 앱처럼 창이 먼저 뜬 뒤에 친구와 통화를 채운다.
    let weak = window.as_weak();
    slint::Timer::single_shot(Duration::from_millis(200), move || {
        if let Some(Err(e)) = weak.upgrade().map(|w| fill(&w, sample)) {
            eprintln!("견본을 채우지 못했어요: {e:#}");
        }
    });
    let wait = Duration::from_secs(match (snapshot, sample) {
        (Some(_), Sample::FullQuiet) => 5,
        (Some(_), Sample::WatchTaken | Sample::FullTaken) => 3,
        (Some(_), _) => 1,
        (None, _) => seconds,
    });
    slint::Timer::single_shot(wait, || {
        let _ = slint::quit_event_loop();
    });
    slint::run_event_loop_until_quit().context("화면 실행 실패")?;
    if let Some(path) = snapshot {
        let shot = window
            .window()
            .take_snapshot()
            .context("그림을 찍지 못했어요")?;
        save_bmp(path, shot.width(), shot.height(), shot.as_bytes())?;
    }
    let _ = window.hide();
    Ok(0)
}

/// RGBA 그림을 24비트 BMP로 저장한다.
fn save_bmp(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    let row = (width as usize * 3).next_multiple_of(4);
    let size = 54 + row * height as usize;
    ensure!(
        rgba.len() == (width * height * 4) as usize,
        "그림 크기가 안 맞아요"
    );
    let mut out = Vec::with_capacity(size);
    out.extend(b"BM");
    for v in [
        size as u32,
        0,
        54,
        40,
        width,
        height,
        1 | 24 << 16,
        0,
        0,
        0,
        0,
        0,
        0,
    ] {
        out.extend(v.to_le_bytes());
    }
    for line in rgba.chunks_exact(width as usize * 4).rev() {
        let start = out.len();
        for p in line.as_chunks::<4>().0 {
            out.extend([p[2], p[1], p[0]]);
        }
        out.resize(start + row, 0);
    }
    std::fs::write(path, out).with_context(|| format!("그림 저장 실패: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{on_ui, window, TempDir};

    #[test]
    fn every_sample_fills_the_screen() {
        use clap::ValueEnum;
        on_ui(|| {
            for sample in Sample::value_variants() {
                let w = window();
                fill(&w, *sample).unwrap();
                let first = matches!(sample, Sample::Nickname | Sample::First);
                let friends = if first { 0 } else { FRIENDS.len() };
                assert_eq!(w.get_friends().row_count(), friends, "{sample:?}");
            }
        });
    }

    #[test]
    fn pictures_are_saved_the_right_way_up() {
        let dir = TempDir::new();
        let path = dir.0.join("a.bmp");
        // 위 줄: 빨강, 초록, 파랑. 아래 줄: 검정
        let mut px = vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255];
        px.extend([0, 0, 0, 255].repeat(3));
        save_bmp(&path, 3, 2, &px).unwrap();
        let b = std::fs::read(&path).unwrap();
        assert_eq!(b.len(), 54 + 12 * 2);
        assert_eq!(&b[54..66], [0; 12], "BMP는 아래 줄부터 적는다");
        assert_eq!(
            &b[66..75],
            [0, 0, 255, 0, 255, 0, 255, 0, 0],
            "파랑, 초록, 빨강 순서"
        );
        assert!(save_bmp(&path, 4, 2, &px).is_err());
    }
}
